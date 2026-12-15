import { Icon } from '~/components/icons/icon';
import { Badge } from '~/components/ui/badge';
import type { ServiceStatus } from '~/utils/services';

type ServiceStatusBadgeProps = {
  status: ServiceStatus;
};

export function ServiceStatusBadge(props: ServiceStatusBadgeProps) {
  const { status } = props;

  switch (status) {
    case 'healthy':
      return (
        <Badge tone="success">
          <Icon name="check" />
          Healthy
        </Badge>
      );
    case 'errors':
      return (
        <Badge tone="critical">
          <Icon name="circle-x" />
          Errors
        </Badge>
      );
    case 'idle':
      return (
        <Badge tone="neutral">
          <Icon name="circle-dashed" />
          Idle
        </Badge>
      );
  }
}
