use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use daroyan_protocol::report::{ContainerSource, ContainerStats};
use log::{debug, warn};
use serde::Deserialize;
use sysinfo::{Pid, System};

use crate::docker_read::{self, DockerRead, helper_path};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const DOCKER_SOCKET: &str = "/var/run/docker.sock";
const LIST_INTERVAL: Duration = Duration::from_secs(30);
const MAX_BACKOFF: u32 = 32;
const MAX_REPORTED: usize = 50;
const SHORT_ID: usize = 12;
const NO_LIMIT: u64 = 1 << 62;

#[derive(Deserialize, Clone, Debug, Default, PartialEq, Eq)]
struct Running {
    id: String,
    name: String,
    #[serde(default)]
    network_mode: Option<String>,
    #[serde(default)]
    project: String,
    #[serde(default)]
    service: String,
    #[serde(default)]
    kamal_service: String,
    #[serde(default)]
    kamal_role: String,
}

impl Running {
    fn group(&self) -> (String, Option<ContainerSource>) {
        if !self.project.is_empty() && !self.service.is_empty() {
            return (
                format!("{}-{}", self.project, self.service),
                Some(ContainerSource::Compose),
            );
        }

        if !self.kamal_service.is_empty() && !self.kamal_role.is_empty() {
            return (
                format!("{}-{}", self.kamal_service, self.kamal_role),
                Some(ContainerSource::Kamal),
            );
        }

        (self.name.clone(), None)
    }

    fn has_own_network(&self) -> bool {
        self.network_mode
            .as_deref()
            .is_none_or(|mode| mode != "host" && !mode.starts_with("container:"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Cgroup {
    Unified(PathBuf),
    Legacy { cpu: PathBuf, memory: Option<PathBuf>, blkio: Option<PathBuf> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counters {
    cpu_usec: u64,
    net: Option<(u64, u64)>,
    io: Option<(u64, u64)>,
}

struct Sample {
    at: Instant,
    counters: Counters,
}

#[derive(Default)]
struct Listing {
    running: Vec<Running>,
    version: u64,
}

type SharedListing = Arc<Mutex<Listing>>;

#[derive(Default)]
pub struct ContainerStatsReader {
    listing: Option<SharedListing>,
    version: u64,
    running: Vec<Running>,
    cgroups: HashMap<String, Cgroup>,
    samples: HashMap<String, Sample>,
}

impl ContainerStatsReader {
    pub fn read(&mut self, system: &System) -> Vec<ContainerStats> {
        if !Path::new(DOCKER_SOCKET).exists() || !helper_path().is_file() {
            return Vec::new();
        }

        self.take_listing();

        let cpus = system.cpus().len().max(1) as f64;
        let now = Instant::now();
        let mut stats = Vec::new();
        let mut samples = HashMap::new();

        for running in &self.running {
            let Some(cgroup) = self.cgroups.get(&running.id) else {
                continue;
            };
            let Some(counters) = read_counters(cgroup, running) else {
                continue;
            };

            let measured = self.samples.get(&running.id).and_then(|previous| {
                let elapsed = now.duration_since(previous.at).as_secs_f64();
                let usage = Usage {
                    previous: &previous.counters,
                    current: &counters,
                    elapsed,
                };

                build_stats(running, cgroup, system, &usage, cpus)
            });
            stats.extend(measured);

            samples.insert(running.id.clone(), Sample { at: now, counters });
        }

        self.samples = samples;
        stats.sort_by_key(|stats| std::cmp::Reverse(stats.mem_used));
        stats.truncate(MAX_REPORTED);

        stats
    }

    fn take_listing(&mut self) {
        if self.listing.is_none() {
            self.listing = start_listing();
        }
        let Some(listing) = &self.listing else {
            return;
        };

        let listing = listing.lock().unwrap_or_else(PoisonError::into_inner);
        if listing.version == self.version {
            return;
        }

        self.version = listing.version;
        self.running = listing.running.clone();
        drop(listing);

        let mut cgroups = std::mem::take(&mut self.cgroups);
        self.cgroups = self
            .running
            .iter()
            .filter_map(|running| {
                let cgroup = cgroups
                    .remove(&running.id)
                    .or_else(|| find_cgroup(Path::new(CGROUP_ROOT), &running.id))?;
                Some((running.id.clone(), cgroup))
            })
            .collect();
    }
}

fn start_listing() -> Option<SharedListing> {
    let listing = SharedListing::default();
    let shared = Arc::clone(&listing);

    let spawned =
        thread::Builder::new()
            .name("container-list".to_string())
            .spawn(move || {
                let mut failures: u32 = 0;

                loop {
                    match docker_read::run(&DockerRead::Running) {
                        Ok(output) => {
                            let mut listing =
                                shared.lock().unwrap_or_else(PoisonError::into_inner);
                            listing.running = parse_running(&output);
                            listing.version += 1;
                            failures = 0;
                        }
                        Err(error) if failures > 0 => {
                            debug!("could not list running containers: {error:#}");
                            failures = failures.saturating_add(1);
                        }
                        Err(error) => {
                            warn!("could not list running containers: {error:#}");
                            failures = 1;
                        }
                    }

                    thread::sleep(LIST_INTERVAL * failures.clamp(1, MAX_BACKOFF));
                }
            });

    match spawned {
        Ok(_) => Some(listing),
        Err(error) => {
            warn!("could not start the container list thread: {error}");
            None
        }
    }
}

fn parse_running(output: &str) -> Vec<Running> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<Running>(line).ok())
        .filter(|running| is_container_id(&running.id))
        .collect()
}

fn is_container_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn find_cgroup(root: &Path, id: &str) -> Option<Cgroup> {
    let relatives = [format!("system.slice/docker-{id}.scope"), format!("docker/{id}")];

    if root.join("cgroup.controllers").is_file() {
        return relatives
            .iter()
            .map(|relative| root.join(relative))
            .find(|path| path.join("cpu.stat").is_file())
            .map(Cgroup::Unified);
    }

    relatives.iter().find_map(|relative| {
        let cpu = ["cpuacct", "cpu,cpuacct"]
            .iter()
            .map(|controller| root.join(controller).join(relative))
            .find(|path| path.join("cpuacct.usage").is_file())?;
        let existing = |controller: &str| {
            Some(root.join(controller).join(relative)).filter(|path| path.is_dir())
        };

        Some(Cgroup::Legacy {
            cpu,
            memory: existing("memory"),
            blkio: existing("blkio"),
        })
    })
}

fn read_counters(cgroup: &Cgroup, running: &Running) -> Option<Counters> {
    let (cpu_usec, io) = match cgroup {
        Cgroup::Unified(path) => (
            read_cpu_stat(&read_text(&path.join("cpu.stat"))?)?,
            read_text(&path.join("io.stat")).map(|text| read_io_stat(&text)),
        ),
        Cgroup::Legacy { cpu, blkio, .. } => (
            read_number(&cpu.join("cpuacct.usage"))? / 1000,
            blkio
                .as_ref()
                .and_then(|blkio| {
                    read_text(&blkio.join("blkio.throttle.io_service_bytes_recursive"))
                })
                .map(|text| read_blkio(&text)),
        ),
    };

    let net = running
        .has_own_network()
        .then(|| first_pid(cgroup))
        .flatten()
        .and_then(|pid| read_container_net(pid, &running.id));

    Some(Counters { cpu_usec, net, io })
}

fn read_container_net(pid: u32, id: &str) -> Option<(u64, u64)> {
    let process = Path::new("/proc").join(pid.to_string());
    let net = read_net_dev(&read_text(&process.join("net/dev"))?);

    read_text(&process.join("cgroup"))
        .filter(|cgroup| cgroup.contains(id))
        .map(|_| net)
}

struct Usage<'a> {
    previous: &'a Counters,
    current: &'a Counters,
    elapsed: f64,
}

fn build_stats(
    running: &Running,
    cgroup: &Cgroup,
    system: &System,
    usage: &Usage,
    cpus: f64,
) -> Option<ContainerStats> {
    let Usage { previous, current, elapsed } = *usage;
    if elapsed <= 0.0 {
        return None;
    }

    let cpu_usec = current.cpu_usec.checked_sub(previous.cpu_usec)? as f64;
    let (group, source) = running.group();
    let (mem_used, mem_limit) = read_memory(cgroup, system);
    let rate = |old: u64, new: u64| {
        new.checked_sub(old)
            .map(|delta| (delta as f64 / elapsed).round() as u64)
    };
    let pair = |old: Option<(u64, u64)>, new: Option<(u64, u64)>| match (old, new) {
        (Some(old), Some(new)) => (rate(old.0, new.0), rate(old.1, new.1)),
        _ => (None, None),
    };
    let (net_in_speed, net_out_speed) = pair(previous.net, current.net);
    let (read_speed, write_speed) = pair(previous.io, current.io);

    Some(ContainerStats {
        id: running.id.chars().take(SHORT_ID).collect(),
        name: running.name.clone(),
        group,
        source,
        cpu: (cpu_usec / (elapsed * 1_000_000.0 * cpus) * 100.0).min(100.0) as f32,
        mem_used,
        mem_limit,
        net_in_speed,
        net_out_speed,
        read_speed,
        write_speed,
    })
}

fn read_memory(cgroup: &Cgroup, system: &System) -> (u64, Option<u64>) {
    let (usage, stat, limit, inactive_key) = match cgroup {
        Cgroup::Unified(path) => (
            read_number(&path.join("memory.current")),
            read_text(&path.join("memory.stat")),
            read_text(&path.join("memory.max")),
            "inactive_file",
        ),
        Cgroup::Legacy { memory: Some(path), .. } => (
            read_number(&path.join("memory.usage_in_bytes")),
            read_text(&path.join("memory.stat")),
            read_text(&path.join("memory.limit_in_bytes")),
            "total_inactive_file",
        ),
        Cgroup::Legacy { memory: None, .. } => (None, None, None, ""),
    };

    let Some(usage) = usage else {
        return (sum_process_memory(cgroup, system), None);
    };

    let inactive = stat
        .as_deref()
        .and_then(|stat| read_stat_value(stat, inactive_key))
        .unwrap_or(0);
    let limit = limit
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|limit| *limit < NO_LIMIT);

    (usage.saturating_sub(inactive), limit)
}

fn sum_process_memory(cgroup: &Cgroup, system: &System) -> u64 {
    list_pids(cgroup)
        .iter()
        .filter_map(|pid| system.process(Pid::from_u32(*pid)))
        .map(sysinfo::Process::memory)
        .sum()
}

fn first_pid(cgroup: &Cgroup) -> Option<u32> {
    read_procs(cgroup)?.lines().find_map(|line| line.trim().parse().ok())
}

fn list_pids(cgroup: &Cgroup) -> Vec<u32> {
    read_procs(cgroup)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

fn read_procs(cgroup: &Cgroup) -> Option<String> {
    let path = match cgroup {
        Cgroup::Unified(path) => path,
        Cgroup::Legacy { cpu, .. } => cpu,
    };

    read_text(&path.join("cgroup.procs"))
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn read_number(path: &Path) -> Option<u64> {
    read_text(path)?.trim().parse().ok()
}

fn read_stat_value(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then(|| value.trim().parse().ok()).flatten()
    })
}

fn read_cpu_stat(text: &str) -> Option<u64> {
    read_stat_value(text, "usage_usec")
}

fn read_io_stat(text: &str) -> (u64, u64) {
    text.split_whitespace()
        .filter_map(|field| {
            let (key, value) = field.split_once('=')?;
            Some((key, value.parse::<u64>().ok()?))
        })
        .fold((0, 0), |(read, write), (key, value)| match key {
            "rbytes" => (read.saturating_add(value), write),
            "wbytes" => (read, write.saturating_add(value)),
            _ => (read, write),
        })
}

fn read_blkio(text: &str) -> (u64, u64) {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (_device, operation, value) =
                (fields.next()?, fields.next()?, fields.next()?);
            Some((operation, value.parse::<u64>().ok()?))
        })
        .fold((0, 0), |(read, write), (operation, value)| match operation {
            "Read" => (read.saturating_add(value), write),
            "Write" => (read, write.saturating_add(value)),
            _ => (read, write),
        })
}

fn read_net_dev(text: &str) -> (u64, u64) {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, counters) = line.split_once(':')?;
            if name.trim() == "lo" {
                return None;
            }

            let mut fields = counters.split_whitespace();
            let received = fields.next()?.parse::<u64>().ok()?;
            let sent = fields.nth(7)?.parse::<u64>().ok()?;

            Some((received, sent))
        })
        .fold((0, 0), |(rx, tx), (line_rx, line_tx)| {
            (rx.saturating_add(line_rx), tx.saturating_add(line_tx))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "02c66ff6ee2631bbb4ec2036cb8c2be08fb79f02fb84ff21c6d5cc30940458fe";

    #[test]
    fn groups_compose_and_kamal_containers() {
        let output = format!(
            "{{\"id\":\"{ID}\",\"name\":\"demo-worker-2\",\"network_mode\":\"demo_default\",\"project\":\"demo\",\"service\":\"worker\",\"kamal_service\":\"\",\"kamal_role\":\"\"}}\n\
             {{\"id\":\"{ID}\",\"name\":\"demo-api-web-4f1c2a9\",\"network_mode\":\"kamal\",\"project\":\"\",\"service\":\"\",\"kamal_service\":\"demo-api\",\"kamal_role\":\"web\"}}\n\
             {{\"id\":\"{ID}\",\"name\":\"caddy\",\"network_mode\":\"host\"}}\n\
             {{\"id\":\"short\",\"name\":\"bad\"}}\n\
             not json\n"
        );
        let running = parse_running(&output);

        assert_eq!(running.len(), 3);
        assert_eq!(
            running[0].group(),
            ("demo-worker".to_string(), Some(ContainerSource::Compose))
        );
        assert_eq!(
            running[1].group(),
            ("demo-api-web".to_string(), Some(ContainerSource::Kamal))
        );
        assert_eq!(running[2].group(), ("caddy".to_string(), None));
        assert!(running[0].has_own_network());
        assert!(!running[2].has_own_network());
    }

    #[test]
    fn reads_cgroup_v2_and_v1_files() {
        assert_eq!(
            read_cpu_stat("usage_usec 9270086\nuser_usec 9254991\nsystem_usec 15094\n"),
            Some(9_270_086)
        );
        assert_eq!(
            read_io_stat(
                "253:0 rbytes=4096 wbytes=8192 rios=1 wios=2\n8:0 rbytes=100 wbytes=0\n"
            ),
            (4196, 8192)
        );
        assert_eq!(read_io_stat(""), (0, 0));
        assert_eq!(
            read_blkio("8:0 Read 300\n8:0 Write 50\n8:0 Total 350\nTotal 350\n"),
            (300, 50)
        );
        assert_eq!(
            read_stat_value("file 4096\ninactive_file 1024\n", "inactive_file"),
            Some(1024)
        );
    }

    #[test]
    fn sums_container_traffic_without_loopback() {
        let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets\n    lo:  500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  eth0:  1112 12 0 0 0 0 0 0 126 3 0 0 0 0 0 0\n";

        assert_eq!(read_net_dev(text), (1112, 126));
    }

    #[test]
    fn reads_cgroup_v1_controllers() {
        let root = std::env::temp_dir()
            .join(format!("daroyan-cgroups-v1-{}", std::process::id()));
        let relative = format!("system.slice/docker-{ID}.scope");
        let cpu = root.join("cpu,cpuacct").join(&relative);
        let memory = root.join("memory").join(&relative);
        let blkio = root.join("blkio").join(&relative);
        for path in [&cpu, &memory, &blkio] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(cpu.join("cpuacct.usage"), "5000000000\n").unwrap();
        fs::write(memory.join("memory.usage_in_bytes"), "73400320\n").unwrap();
        fs::write(
            memory.join("memory.stat"),
            "cache 1048576\ntotal_inactive_file 10485760\n",
        )
        .unwrap();
        fs::write(memory.join("memory.limit_in_bytes"), "9223372036854771712\n").unwrap();
        fs::write(
            blkio.join("blkio.throttle.io_service_bytes_recursive"),
            "8:0 Read 4096\n8:0 Write 1024\n8:0 Total 5120\nTotal 5120\n",
        )
        .unwrap();

        let cgroup = find_cgroup(&root, ID).unwrap();
        assert_eq!(
            cgroup,
            Cgroup::Legacy {
                cpu,
                memory: Some(memory.clone()),
                blkio: Some(blkio)
            }
        );

        let running = Running {
            id: ID.to_string(),
            network_mode: Some("host".to_string()),
            ..Running::default()
        };
        let counters = read_counters(&cgroup, &running).unwrap();
        assert_eq!(counters.cpu_usec, 5_000_000);
        assert_eq!(counters.io, Some((4096, 1024)));
        assert_eq!(counters.net, None);
        assert_eq!(read_memory(&cgroup, &System::new()), (62_914_560, None));

        fs::write(memory.join("memory.limit_in_bytes"), "268435456\n").unwrap();
        assert_eq!(read_memory(&cgroup, &System::new()).1, Some(268_435_456));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finds_systemd_and_cgroupfs_paths() {
        let root =
            std::env::temp_dir().join(format!("daroyan-cgroups-{}", std::process::id()));
        let systemd = root.join(format!("system.slice/docker-{ID}.scope"));
        fs::create_dir_all(&systemd).unwrap();
        fs::write(root.join("cgroup.controllers"), "cpu memory").unwrap();
        fs::write(systemd.join("cpu.stat"), "usage_usec 10\n").unwrap();

        assert_eq!(find_cgroup(&root, ID), Some(Cgroup::Unified(systemd.clone())));

        fs::remove_dir_all(&systemd).unwrap();
        let cgroupfs = root.join(format!("docker/{ID}"));
        fs::create_dir_all(&cgroupfs).unwrap();
        fs::write(cgroupfs.join("cpu.stat"), "usage_usec 10\n").unwrap();

        assert_eq!(find_cgroup(&root, ID), Some(Cgroup::Unified(cgroupfs)));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn measures_cpu_as_a_share_of_the_host() {
        let running = Running {
            id: ID.to_string(),
            name: "app".to_string(),
            ..Running::default()
        };
        let cgroup = Cgroup::Legacy {
            cpu: PathBuf::from("/missing"),
            memory: None,
            blkio: None,
        };
        let previous = Counters {
            cpu_usec: 1_000_000,
            net: Some((100, 100)),
            io: None,
        };
        let current = Counters {
            cpu_usec: 3_000_000,
            net: Some((1100, 50)),
            io: None,
        };
        let usage = Usage {
            previous: &previous,
            current: &current,
            elapsed: 10.0,
        };
        let stats = build_stats(&running, &cgroup, &System::new(), &usage, 4.0).unwrap();

        assert_eq!(stats.id, "02c66ff6ee26");
        assert!((stats.cpu - 5.0).abs() < 0.001);
        assert_eq!(stats.net_in_speed, Some(100));
        assert_eq!(stats.net_out_speed, None);
        assert_eq!(stats.read_speed, None);

        let restarted = Counters { cpu_usec: 2_000, net: None, io: None };
        let usage = Usage {
            previous: &current,
            current: &restarted,
            elapsed: 10.0,
        };
        assert!(build_stats(&running, &cgroup, &System::new(), &usage, 4.0).is_none());
    }
}
