import type { Schemas } from '@daroyan/client';
import { useMutation, useQuery } from '@tanstack/react-query';
import { useId, useRef, useState } from 'react';
import { Link, useNavigate } from 'react-router';

import { FormSection } from '~/components/alerts/form-section';
import { SelectField } from '~/components/alerts/select-field';
import { Icon } from '~/components/icons/icon';
import { Button } from '~/components/ui/button';
import { FieldRow } from '~/components/ui/field-row';
import { Input } from '~/components/ui/input';
import { PageBar } from '~/components/ui/page-bar';
import { SaveBar } from '~/components/ui/save-bar';
import { Switch } from '~/components/ui/switch';
import { Segmented } from '~/components/ui/segmented';
import { Select } from '~/components/ui/select';
import { CheckRules, getCheckRules } from '~/components/uptime/check-rules';
import { RequestSection } from '~/components/uptime/request-section';
import { queryClient } from '~/lib/query-client';
import { toast } from '~/lib/toast';
import { alertRuleQueries, createAlertRuleOptions, integrationQueries } from '~/queries/alerts';
import { createUptimeCheckOptions, updateUptimeCheckOptions, uptimeCheckQueries } from '~/queries/uptime';
import type { UptimeCheckInput } from '~/queries/uptime';
import { joinNames } from '~/utils/format';
import {
  CHECK_KINDS,
  formatStreak,
  getCheckKind,
  getRequestBody,
  getRequestDraft,
  INTERVAL_OPTIONS,
  isRequestValid,
  RETRY_OPTIONS,
  STREAK_OPTIONS,
  TIMEOUT_OPTIONS,
} from '~/utils/uptime';
import type { CheckKind } from '~/utils/uptime';

const METHOD_OPTIONS = ['GET', 'HEAD', 'POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS'].map((method) => ({
  value: method,
  label: method,
}));

const JSON_OP_OPTIONS = [
  { value: 'equals', label: 'Equals' },
  { value: 'contains', label: 'Contains' },
  { value: 'below', label: 'Below' },
  { value: 'above', label: 'Above' },
];

const RECORD_OPTIONS = ['A', 'AAAA', 'CNAME', 'MX', 'TXT', 'NS'].map((record) => ({ value: record, label: record }));

const HOST_PATTERN = /^[A-Za-z0-9._-]+$/;
const HOST_PORT_PATTERN = /^(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9._-]+):\d{1,5}$/;
const IP_PATTERN = /^([0-9.]+|[0-9A-Fa-f:]+)$/;

function getTargetValid(kind: CheckKind, target: string) {
  const value = target.trim();
  switch (kind) {
    case 'http':
      return /^https?:\/\/\S+$/.test(value);
    case 'tcp':
    case 'udp':
      return HOST_PORT_PATTERN.test(value);
    case 'ping':
      return HOST_PATTERN.test(value) || IP_PATTERN.test(value);
    case 'dns':
      return HOST_PATTERN.test(value) && /[A-Za-z]/.test(value);
  }
}

function getPayload(kind: CheckKind, httpBody: string | null, payload: string) {
  if (kind === 'http') {
    return httpBody;
  }
  if (kind === 'udp') {
    return payload.trim() || null;
  }
  return null;
}

function getExpectDescription(kind: CheckKind) {
  if (kind === 'dns') {
    return 'The check fails when the record does not resolve.';
  }
  if (kind === 'udp') {
    return 'The check fails when no reply comes back before the timeout.';
  }
  return 'The check fails when the response does not match.';
}

type CheckFormProps = {
  check?: Schemas['UptimeCheck'];
};

export function CheckForm(props: CheckFormProps) {
  const { check } = props;

  const [version, setVersion] = useState(0);

  return <CheckFormBody key={version} check={check} onDiscard={() => setVersion(version + 1)} />;
}

type CheckFormBodyProps = CheckFormProps & {
  onDiscard: () => void;
};

function readOptionalNumber(value: string) {
  return value.trim() === '' ? null : Number(value);
}

function getStreakItems(one: string, many: string) {
  return STREAK_OPTIONS.map((count) => ({ value: count.toString(), label: formatStreak(count, one, many) }));
}

function CheckFormBody(props: CheckFormBodyProps) {
  const { check, onDiscard } = props;

  const formRef = useRef<HTMLFormElement>(null);
  const jsonLabelId = useId();
  const navigate = useNavigate();

  const [name, setName] = useState(check?.name ?? '');
  const [kind, setKind] = useState<CheckKind>(getCheckKind(check?.kind ?? 'http'));
  const [target, setTarget] = useState(check?.target ?? '');
  const [method, setMethod] = useState(check?.method ?? 'GET');
  const [expectedStatus, setExpectedStatus] = useState(check?.expected_status?.toString() ?? '');
  const [bodyContains, setBodyContains] = useState(check?.body_contains ?? '');
  const [bodyExcludes, setBodyExcludes] = useState(check?.body_excludes ?? '');
  const [jsonPath, setJsonPath] = useState(check?.json_path ?? '');
  const [jsonOp, setJsonOp] = useState(check?.json_op ?? 'equals');
  const [jsonValue, setJsonValue] = useState(check?.json_value ?? '');
  const [dnsRecord, setDnsRecord] = useState(check?.dns_record ?? 'A');
  const [dnsResolver, setDnsResolver] = useState(check?.dns_resolver ?? '');
  const [payload, setPayload] = useState(check?.kind === 'udp' ? (check.request_body ?? '') : '');
  const [request, setRequest] = useState(() => getRequestDraft(check));
  const [intervalSecs, setIntervalSecs] = useState(check?.interval_secs ?? 60);
  const [timeoutSecs, setTimeoutSecs] = useState(check?.timeout_secs ?? 10);
  const [failureThreshold, setFailureThreshold] = useState(check?.failure_threshold ?? 3);
  const [successThreshold, setSuccessThreshold] = useState(check?.success_threshold ?? 2);
  const [retrySecs, setRetrySecs] = useState(check?.retry_interval_secs ?? 30);

  const status = readOptionalNumber(expectedStatus);
  const isStatusValid = status === null || (Number.isInteger(status) && status >= 100 && status <= 599);
  const isTargetValid = getTargetValid(kind, target);
  const hasJsonPath = !!jsonPath.trim();
  const isJsonValid = !hasJsonPath || (/^\$/.test(jsonPath.trim()) && !!jsonValue.trim());
  const isResolverValid = !dnsResolver.trim() || IP_PATTERN.test(dnsResolver.trim());
  const isHttp = kind === 'http';
  const hasExpectText = isHttp || kind === 'dns' || kind === 'udp';

  const timeout = Math.min(timeoutSecs, intervalSecs - 1);
  const retryOptions = RETRY_OPTIONS.filter((option) => option.value > timeout && option.value <= intervalSecs);
  const retry = retryOptions.some((option) => option.value === retrySecs) ? retrySecs : retryOptions[0].value;

  const requestBody = getRequestBody(request, method);
  const body: UptimeCheckInput = {
    name: name.trim(),
    kind,
    target: target.trim(),
    method: isHttp ? method : 'GET',
    expected_status: isHttp ? status : null,
    body_contains: hasExpectText ? bodyContains.trim() || null : null,
    body_excludes: isHttp ? bodyExcludes.trim() || null : null,
    json_path: isHttp && hasJsonPath ? jsonPath.trim() : null,
    json_op: isHttp && hasJsonPath ? jsonOp : null,
    json_value: isHttp && hasJsonPath ? jsonValue.trim() : null,
    dns_record: kind === 'dns' ? dnsRecord : null,
    dns_resolver: kind === 'dns' ? dnsResolver.trim() || null : null,
    headers: isHttp ? requestBody.headers : [],
    auth: isHttp ? requestBody.auth : null,
    request_body: getPayload(kind, requestBody.request_body, payload),
    follow_redirects: requestBody.follow_redirects,
    accept_invalid_certs: isHttp && requestBody.accept_invalid_certs,
    interval_secs: intervalSecs,
    timeout_secs: timeout,
    paused: check?.paused ?? false,
    failure_threshold: failureThreshold,
    success_threshold: successThreshold,
    retry_interval_secs: retry,
  };

  const { data: rules } = useQuery(alertRuleQueries.list());
  const { data: integrations } = useQuery(integrationQueries.list());
  const isCovered = getCheckRules(rules ?? []).some((rule) => rule.enabled && rule.condition.kind === 'uptime_down');
  const [pickedAlertDown, setPickedAlertDown] = useState<boolean>();
  const alertDown = pickedAlertDown ?? (!!rules && !isCovered);
  const createRule = useMutation({ ...createAlertRuleOptions(), meta: { errorMessage: 'The check was created, but its alert rule was not' } });

  const onSaved = async (saved: Schemas['UptimeCheck']) => {
    if (!check && alertDown) {
      await createRule
        .mutateAsync({
          name: `${saved.name} Down`,
          condition: { kind: 'uptime_down' },
          for_secs: 0,
          scope: { kind: 'checks', check_ids: [saved.id] },
          integration_ids: (integrations ?? []).map((integration) => integration.id),
        })
        .then(() => queryClient.invalidateQueries({ queryKey: alertRuleQueries.all() }))
        .catch(() => undefined);
    }
    queryClient.invalidateQueries({ queryKey: uptimeCheckQueries.all() });
    toast.success(check ? `Saved ${saved.name}` : `Created ${saved.name}`);
    navigate(`/uptime/${saved.id}`);
  };
  const create = useMutation({
    ...createUptimeCheckOptions(),
    onSuccess: onSaved,
    meta: { errorMessage: 'The check could not be created' },
  });
  const update = useMutation({
    ...updateUptimeCheckOptions(),
    onSuccess: onSaved,
    meta: { errorMessage: 'The check could not be saved' },
  });

  const isOptionsValid = !isHttp || (isJsonValid && isRequestValid(request));
  const canSave = !!body.name && isTargetValid && isStatusValid && isResolverValid && isOptionsValid;
  const snapshot = JSON.stringify(body);
  const [savedSnapshot] = useState(snapshot);
  const isSaving = create.isPending || update.isPending || createRule.isPending;
  const backTo = check ? `/uptime/${check.id}` : '/uptime';

  const save = () => {
    if (check) {
      update.mutate({ checkId: check.id, body });
    } else {
      create.mutate(body);
    }
  };

  return (
    <div className="flex min-h-full flex-col bg-surface-default">
      <PageBar backTo={backTo} icon="activity" title="Uptime">
        {!check && (
          <>
            <Button nativeButton={false} variant="secondary" className="w-fit" render={<Link to={backTo} />}>
              Cancel
            </Button>
            <Button className="w-fit" disabled={!canSave || isSaving} onClick={() => formRef.current?.requestSubmit()}>
              {isSaving && <Icon name="loader" className="animate-spin" />}
              Create Check
            </Button>
          </>
        )}
      </PageBar>
      {check && (
        <SaveBar
          isDirty={snapshot !== savedSnapshot}
          isSaving={isSaving}
          canSave={canSave}
          onSave={() => formRef.current?.requestSubmit()}
          onDiscard={onDiscard}
        />
      )}

      <div className="flex justify-center px-10 pt-3 pb-16 max-lg:px-4">
        <form
          ref={formRef}
          onSubmit={(event) => {
            event.preventDefault();
            if (canSave) {
              save();
            }
          }}
          className="flex w-200 max-w-full min-w-0 flex-col gap-8"
        >
          <div className="flex flex-col gap-1">
            <h1 className="text-title-page font-semibold">{check ? 'Edit Check' : 'New Check'}</h1>
            <p className="text-body text-text-secondary">
              Daroyan calls it from this server on a schedule, and tells you when it stops answering.
            </p>
          </div>

          <FormSection title="Check">
            <div className="flex flex-col gap-5 p-4">
              <FieldRow label="Name" hint="Shown in the list and in alert messages.">
                {({ inputId, hintId }) => (
                  <Input
                    id={inputId}
                    aria-describedby={hintId}
                    value={name}
                    onValueChange={setName}
                    placeholder="API"
                    maxLength={100}
                    required
                    autoFocus={!check}
                  />
                )}
              </FieldRow>
              <div className="flex flex-wrap items-center gap-4">
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="text-body font-medium">Type</span>
                  <span className="text-body text-text-secondary">
                    {CHECK_KINDS.find((item) => item.value === kind)?.description}
                  </span>
                </div>
                <Segmented label="Type" value={kind} items={CHECK_KINDS} onValueChange={setKind} />
              </div>
              {kind === 'http' && (
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-[7rem_1fr]">
                  <SelectField label="Method" value={method} onValueChange={(value) => setMethod(value ?? 'GET')} items={METHOD_OPTIONS} />
                  <FieldRow label="URL">
                    {({ inputId }) => (
                      <Input
                        id={inputId}
                        value={target}
                        onValueChange={setTarget}
                        placeholder="https://api.example.com/health"
                        aria-invalid={(!!target && !isTargetValid) || undefined}
                        className="font-mono"
                        required
                      />
                    )}
                  </FieldRow>
                </div>
              )}
              {kind === 'tcp' && (
                <TargetField label="Host and Port" value={target} onValueChange={setTarget} placeholder="smtp.example.com:587" isValid={isTargetValid} />
              )}
              {kind === 'ping' && (
                <TargetField
                  label="Host"
                  hint="A host name or an IP address."
                  value={target}
                  onValueChange={setTarget}
                  placeholder="example.com"
                  isValid={isTargetValid}
                />
              )}
              {kind === 'dns' && (
                <div className="flex flex-col gap-1.5">
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_7.5rem_12.5rem]">
                    <TargetField label="Host" value={target} onValueChange={setTarget} placeholder="example.com" isValid={isTargetValid} />
                    <SelectField label="Record" value={dnsRecord} onValueChange={(value) => setDnsRecord(value ?? 'A')} items={RECORD_OPTIONS} />
                    <FieldRow label="Resolver">
                      {({ inputId }) => (
                        <Input
                          id={inputId}
                          value={dnsResolver}
                          onValueChange={setDnsResolver}
                          placeholder="System resolver"
                          aria-invalid={!isResolverValid || undefined}
                          className="font-mono"
                        />
                      )}
                    </FieldRow>
                  </div>
                  <p className="text-caption text-text-secondary">
                    Leave the resolver empty to use the server’s own, or enter one like 1.1.1.1.
                  </p>
                </div>
              )}
              {kind === 'udp' && (
                <div className="flex flex-col gap-1.5">
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_18.75rem]">
                    <TargetField
                      label="Host and Port"
                      value={target}
                      onValueChange={setTarget}
                      placeholder="game.example.com:27015"
                      isValid={isTargetValid}
                    />
                    <FieldRow label="Send">
                      {({ inputId }) => (
                        <Input id={inputId} value={payload} onValueChange={setPayload} placeholder="Nothing" maxLength={1000} className="font-mono" />
                      )}
                    </FieldRow>
                  </div>
                  <p className="text-caption text-text-secondary">
                    Many UDP services only reply to a message they know, so add the text to send.
                  </p>
                </div>
              )}
            </div>
          </FormSection>

          {isHttp && <RequestSection method={method} draft={request} onChange={setRequest} />}

          {isHttp && (
            <FormSection title="Expect" description={getExpectDescription(kind)}>
              <div className="flex flex-col gap-5 p-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <FieldRow label="Status">
                    {({ inputId }) => (
                      <Input
                        id={inputId}
                        inputMode="numeric"
                        value={expectedStatus}
                        onValueChange={(next) => setExpectedStatus(next.replace(/\D/g, ''))}
                        placeholder="Any 2xx or 3xx"
                        aria-invalid={!isStatusValid || undefined}
                      />
                    )}
                  </FieldRow>
                  <FieldRow label="Body Contains">
                    {({ inputId }) => (
                      <Input id={inputId} value={bodyContains} onValueChange={setBodyContains} placeholder="Any body" maxLength={200} />
                    )}
                  </FieldRow>
                  <FieldRow label="Body Does Not Contain">
                    {({ inputId }) => (
                      <Input id={inputId} value={bodyExcludes} onValueChange={setBodyExcludes} placeholder="Maintenance mode" maxLength={200} />
                    )}
                  </FieldRow>
                </div>
                <div role="group" aria-labelledby={jsonLabelId} className="flex flex-col gap-1.5">
                  <span id={jsonLabelId} className="text-body font-medium">
                    JSON Value
                  </span>
                  <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-[1fr_8.75rem_1fr]">
                    <Input
                      aria-label="JSONPath"
                      value={jsonPath}
                      onValueChange={setJsonPath}
                      placeholder="$.status"
                      maxLength={200}
                      aria-invalid={(hasJsonPath && !/^\$/.test(jsonPath.trim())) || undefined}
                      className="font-mono"
                    />
                    <Select.Root items={JSON_OP_OPTIONS} value={jsonOp} onValueChange={(value) => setJsonOp((value as string | null) ?? 'equals')}>
                      <Select.Trigger aria-label="Comparison">
                        <Select.Value />
                      </Select.Trigger>
                      <Select.Portal>
                        <Select.Positioner>
                          <Select.Popup>
                            {JSON_OP_OPTIONS.map((option) => (
                              <Select.Item key={option.value} value={option.value}>
                                {option.label}
                              </Select.Item>
                            ))}
                          </Select.Popup>
                        </Select.Positioner>
                      </Select.Portal>
                    </Select.Root>
                    <Input
                      aria-label="Expected JSON value"
                      value={jsonValue}
                      onValueChange={setJsonValue}
                      placeholder="ok"
                      maxLength={200}
                      aria-invalid={(hasJsonPath && !jsonValue.trim()) || undefined}
                    />
                  </div>
                  <p className="text-caption text-text-secondary">
                    Reads one value from a JSON body, like $.status or $.checks[0].healthy. Leave the path empty to skip it.
                  </p>
                </div>
              </div>
            </FormSection>
          )}

          {(kind === 'dns' || kind === 'udp') && (
            <FormSection title="Expect" description={getExpectDescription(kind)}>
              <div className="p-4">
                <FieldRow
                  label={kind === 'dns' ? 'Answer Contains' : 'Response Contains'}
                  hint={kind === 'dns' ? 'Passes when one of the answers contains this text, like an IP address or a mail host.' : undefined}
                >
                  {({ inputId, hintId }) => (
                    <Input
                      id={inputId}
                      aria-describedby={hintId}
                      value={bodyContains}
                      onValueChange={setBodyContains}
                      placeholder={kind === 'dns' ? 'Any answer' : 'Any reply'}
                      maxLength={200}
                    />
                  )}
                </FieldRow>
              </div>
            </FormSection>
          )}

          <FormSection
            title="Schedule"
            description="Runs from this server. The timeout must be shorter than the interval."
          >
            <div className="grid grid-cols-1 gap-3 p-4 sm:grid-cols-2">
              <SelectField
                label="Every"
                value={intervalSecs.toString()}
                onValueChange={(value) => setIntervalSecs(Number(value))}
                items={INTERVAL_OPTIONS.map((option) => ({ value: option.value.toString(), label: option.label }))}
              />
              <SelectField
                label="Timeout"
                value={timeoutSecs.toString()}
                onValueChange={(value) => setTimeoutSecs(Number(value))}
                items={TIMEOUT_OPTIONS.map((option) => ({ value: option.value.toString(), label: option.label }))}
              />
            </div>
          </FormSection>

          <FormSection
            title="Confirmation"
            description="A failed check is retried before it counts as down, so a short network blip does not open an outage."
          >
            <div className="grid grid-cols-1 gap-3 p-4 sm:grid-cols-3">
              <SelectField
                label="Down After"
                value={failureThreshold.toString()}
                onValueChange={(value) => setFailureThreshold(Number(value ?? 3))}
                items={getStreakItems('failure', 'failures')}
              />
              <SelectField
                label="Retry Every"
                value={retry.toString()}
                onValueChange={(value) => setRetrySecs(Number(value ?? 30))}
                items={retryOptions.map((option) => ({ value: option.value.toString(), label: option.label }))}
              />
              <SelectField
                label="Up After"
                value={successThreshold.toString()}
                onValueChange={(value) => setSuccessThreshold(Number(value ?? 2))}
                items={getStreakItems('success', 'successes')}
              />
            </div>
          </FormSection>

          <FormSection title="Alerts" description="Alert rules decide who hears about this check.">
            {!check && (
              <AlertDownRow
                name={name.trim() || 'Check'}
                integrations={integrations ?? []}
                checked={alertDown}
                onCheckedChange={setPickedAlertDown}
              />
            )}
            <CheckRules checkId={check?.id} checkName={check?.name} />
          </FormSection>
        </form>
      </div>

    </div>
  );
}

type TargetFieldProps = {
  label: string;
  hint?: string;
  value: string;
  placeholder: string;
  isValid: boolean;
  onValueChange: (value: string) => void;
};

function TargetField(props: TargetFieldProps) {
  const { label, hint, value, placeholder, isValid, onValueChange } = props;

  return (
    <FieldRow label={label} hint={hint}>
      {({ inputId, hintId }) => (
        <Input
          id={inputId}
          aria-describedby={hint ? hintId : undefined}
          value={value}
          onValueChange={onValueChange}
          placeholder={placeholder}
          aria-invalid={(!!value && !isValid) || undefined}
          className="font-mono"
          required
        />
      )}
    </FieldRow>
  );
}

type AlertDownRowProps = {
  name: string;
  integrations: Schemas['Integration'][];
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
};

function AlertDownRow(props: AlertDownRowProps) {
  const { name, integrations, checked, onCheckedChange } = props;

  const titleId = useId();
  const names = integrations.map((integration) => integration.name);
  const audience =
    names.length === 0
      ? 'No integrations yet, so add one in Settings to hear about it.'
      : `Sent to ${names.length > 3 ? `${names.length} integrations` : joinNames(names)}.`;

  return (
    <div className="flex items-center gap-3 px-4 py-3">
      <Icon name="bell" className="shrink-0" />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span id={titleId} className="truncate text-body font-medium">
          Alert when it goes down
        </span>
        <span className="text-body text-text-secondary">
          Creates the rule {name} Down for this check. {audience}
        </span>
      </div>
      <Switch.Root aria-labelledby={titleId} checked={checked} onCheckedChange={onCheckedChange}>
        <Switch.Thumb />
      </Switch.Root>
    </div>
  );
}
