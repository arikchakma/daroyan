import { FieldGrid } from '~/components/alerts/field-grid';
import { ForField } from '~/components/alerts/for-field';
import { LogConditionFields } from '~/components/alerts/log-condition-fields';
import { LoginConditionFields } from '~/components/alerts/login-condition-fields';
import { MetricConditionFields } from '~/components/alerts/metric-condition-fields';
import { TraceConditionFields } from '~/components/alerts/trace-condition-fields';
import { UnitField } from '~/components/alerts/unit-field';
import { FieldRow } from '~/components/ui/field-row';
import { Input } from '~/components/ui/input';
import {
  getUnit,
  hasSubjectName,
  hasThreshold,
  isContainerKind,
  isLoginKind,
  isProcessKind,
  isTraceKind,
  isExpiryKind,
} from '~/utils/alerts';
import { isLimitValid, isOptionalNumber } from '~/utils/rule-form';
import type { RuleFormChange, RuleFormState } from '~/utils/rule-form';

type ConditionFieldsProps = {
  form: RuleFormState;
  onChange: RuleFormChange;
};

export function ConditionFields(props: ConditionFieldsProps) {
  const { form, onChange } = props;

  const { kind } = form;
  const forField = <ForField kind={kind} value={form.forSecs} onValueChange={(forSecs) => onChange({ forSecs })} />;

  if (kind === 'logs') {
    return <LogConditionFields form={form} onChange={onChange} />;
  }

  if (isLoginKind(kind)) {
    return <LoginConditionFields form={form} onChange={onChange} />;
  }

  if (isTraceKind(kind)) {
    return <TraceConditionFields form={form} onChange={onChange} />;
  }

  if (kind === 'metric') {
    return <MetricConditionFields form={form} onChange={onChange} />;
  }

  if (hasThreshold(kind)) {
    const direction = isExpiryKind(kind) ? 'Below' : 'Above';
    const unit = getUnit(kind);
    const thresholds = (
      <FieldGrid columns={form.isWarningOpen ? 3 : 2}>
        <UnitField
          label={form.isWarningOpen ? `Critical ${direction}` : direction}
          unit={unit}
          value={form.critical}
          onValueChange={(critical) => onChange({ critical })}
          isInvalid={!isLimitValid(form)}
        />
        {form.isWarningOpen && (
          <UnitField
            label={`Warning ${direction}`}
            unit={unit}
            value={form.warning}
            onValueChange={(warning) => onChange({ warning })}
            placeholder="Off"
            isInvalid={!isOptionalNumber(form.warning)}
          />
        )}
        {forField}
      </FieldGrid>
    );

    if (!isContainerKind(kind)) {
      return thresholds;
    }

    return (
      <>
        <FieldGrid hint="A compose service, a Kamal service and role, or a container name, as the server page shows it.">
          <FieldRow label="Container">
            {({ inputId }) => (
              <Input
                id={inputId}
                value={form.subjectName}
                onValueChange={(subjectName) => onChange({ subjectName })}
                placeholder="Any container"
              />
            )}
          </FieldRow>
        </FieldGrid>
        {thresholds}
      </>
    );
  }

  if (hasSubjectName(kind)) {
    const isProcess = isProcessKind(kind);

    return (
      <FieldGrid>
        <FieldRow label={isProcess ? 'Process' : 'Port'}>
          {({ inputId }) => (
            <Input
              id={inputId}
              value={form.subjectName}
              onValueChange={(subjectName) => onChange({ subjectName })}
              placeholder={isProcess ? 'Any watched process' : 'Any watched port'}
            />
          )}
        </FieldRow>
        {forField}
      </FieldGrid>
    );
  }

  return forField;
}
