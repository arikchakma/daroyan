import { useId, useRef } from 'react';

import { FormSection } from '~/components/alerts/form-section';
import { SettingRow } from '~/components/alerts/setting-row';
import { Icon } from '~/components/icons/icon';
import { Button } from '~/components/ui/button';
import { FieldRow } from '~/components/ui/field-row';
import { Input } from '~/components/ui/input';
import { Segmented } from '~/components/ui/segmented';
import { Switch } from '~/components/ui/switch';
import { cn } from '~/utils/classname';
import { BODY_METHODS, getUsableDraft, isHeaderNameValid, MAX_HEADERS } from '~/utils/uptime';
import type { AuthKind, HeaderDraft, RequestDraft } from '~/utils/uptime';

const AUTH_KINDS: { value: AuthKind; label: string }[] = [
  { value: 'none', label: 'None' },
  { value: 'basic', label: 'Basic' },
  { value: 'bearer', label: 'Bearer' },
];

const SAVED_PLACEHOLDER = '••••••••••••';

type RequestSectionProps = {
  method: string;
  draft: RequestDraft;
  canKeepSaved: boolean;
  onChange: (draft: RequestDraft) => void;
};

export function RequestSection(props: RequestSectionProps) {
  const { method, draft: rawDraft, canKeepSaved, onChange } = props;

  const headersId = useId();
  const authId = useId();
  const nextHeaderId = useRef(0);
  const draft = getUsableDraft(rawDraft, canKeepSaved);

  const update = (changes: Partial<RequestDraft>) => onChange({ ...rawDraft, ...changes });
  const updateHeader = (id: string, changes: Partial<HeaderDraft>) =>
    update({ headers: rawDraft.headers.map((header) => (header.id === id ? { ...header, ...changes } : header)) });
  const renameHeader = (header: HeaderDraft, name: string) => {
    const isSameName = name.trim().toLowerCase() === header.name.trim().toLowerCase();
    updateHeader(header.id, { name, isSaved: header.isSaved && isSameName });
  };
  const addHeader = () => {
    nextHeaderId.current += 1;
    update({ headers: [...rawDraft.headers, { id: `new-${nextHeaderId.current}`, name: '', value: '', isSaved: false }] });
  };

  return (
    <FormSection title="Request" description="Sent with every check. Leave it empty for a plain request.">
      <div className="flex flex-col gap-5 p-4">
        <div role="group" aria-labelledby={headersId} className="flex flex-col gap-1.5">
          <span id={headersId} className="text-body font-medium">
            Headers
          </span>
          {draft.headers.map((header) => (
            <div key={header.id} className="flex items-center gap-1.5">
              <Input
                aria-label="Header name"
                value={header.name}
                onValueChange={(name) => renameHeader(header, name)}
                placeholder="Accept"
                aria-invalid={!isHeaderNameValid(header, draft) || undefined}
                className="w-60 shrink-0 font-mono max-sm:w-32"
              />
              <SecretInput
                label={`${header.name || 'Header'} value`}
                value={header.value}
                isSaved={header.isSaved}
                placeholder="application/json"
                onValueChange={(value) => updateHeader(header.id, { value })}
              />
              <button
                type="button"
                aria-label={`Remove ${header.name || 'header'}`}
                onClick={() => update({ headers: rawDraft.headers.filter((item) => item.id !== header.id) })}
                className="flex size-8 shrink-0 items-center justify-center rounded-md text-text-secondary outline-none hover:bg-surface-fill hover:text-text-primary focus-visible:ring-2 focus-visible:ring-text-link/40"
              >
                <Icon name="x" />
              </button>
            </div>
          ))}
          <Button type="button" variant="secondary" className="w-fit" disabled={draft.headers.length >= MAX_HEADERS} onClick={addHeader}>
            <Icon name="plus" />
            Add Header
          </Button>
        </div>

        {BODY_METHODS.includes(method) && (
          <FieldRow label="Body" hint="Sent with POST, PUT and PATCH requests.">
            {({ inputId, hintId }) => (
              <textarea
                id={inputId}
                aria-describedby={hintId}
                value={draft.body}
                onChange={(event) => update({ body: event.target.value })}
                placeholder='{ "ping": true }'
                maxLength={10_000}
                rows={4}
                className="block w-full resize-y rounded-lg border border-border-ring bg-surface-default px-3 py-2 font-mono text-code text-text-primary outline-none placeholder:text-text-tertiary focus-visible:border-border-strong"
              />
            )}
          </FieldRow>
        )}

        <div className="flex flex-col gap-4">
          <div className="flex flex-wrap items-center gap-4">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span id={authId} className="text-body font-medium">
                Auth
              </span>
              <span className="text-body text-text-secondary">Sent as the Authorization header.</span>
            </div>
            <Segmented
              label="Auth"
              labelledBy={authId}
              value={draft.authKind}
              items={AUTH_KINDS}
              onValueChange={(authKind) => update({ authKind })}
            />
          </div>
          {draft.authKind === 'basic' && (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FieldRow label="User Name">
                {({ inputId }) => (
                  <Input
                    id={inputId}
                    value={draft.username}
                    onValueChange={(username) => update({ username })}
                    aria-invalid={draft.username.includes(':') || undefined}
                    autoComplete="off"
                  />
                )}
              </FieldRow>
              <FieldRow label="Password" hint={draft.hasSavedPassword ? 'Stored encrypted. Leave it as it is to keep the saved password.' : 'Stored encrypted.'}>
                {({ inputId, hintId }) => (
                  <SecretInput
                    id={inputId}
                    describedBy={hintId}
                    label="Password"
                    value={draft.password}
                    isSaved={draft.hasSavedPassword}
                    onValueChange={(password) => update({ password })}
                  />
                )}
              </FieldRow>
            </div>
          )}
          {draft.authKind === 'bearer' && (
            <FieldRow label="Token" hint={draft.hasSavedToken ? 'Stored encrypted. Leave it as it is to keep the saved token.' : 'Stored encrypted.'}>
              {({ inputId, hintId }) => (
                <SecretInput
                  id={inputId}
                  describedBy={hintId}
                  label="Token"
                  value={draft.token}
                  isSaved={draft.hasSavedToken}
                  onValueChange={(token) => update({ token })}
                />
              )}
            </FieldRow>
          )}
        </div>
      </div>
      <SettingRow
        title="Follow Redirects"
        description="Follows up to 5 redirects. Turn it off to check the first response."
        className="px-4"
        actions={(labelId) => (
          <Switch.Root aria-labelledby={labelId} checked={draft.followRedirects} onCheckedChange={(followRedirects) => update({ followRedirects })}>
            <Switch.Thumb />
          </Switch.Root>
        )}
      />
      <SettingRow
        title="Accept Invalid Certificates"
        description="For self-signed certificates. The expiry date is still read."
        className="px-4"
        actions={(labelId) => (
          <Switch.Root
            aria-labelledby={labelId}
            checked={draft.acceptInvalidCerts}
            onCheckedChange={(acceptInvalidCerts) => update({ acceptInvalidCerts })}
          >
            <Switch.Thumb />
          </Switch.Root>
        )}
      />
    </FormSection>
  );
}

type SecretInputProps = {
  id?: string;
  describedBy?: string;
  label: string;
  value: string;
  isSaved: boolean;
  placeholder?: string;
  onValueChange: (value: string) => void;
};

function SecretInput(props: SecretInputProps) {
  const { id, describedBy, label, value, isSaved, placeholder, onValueChange } = props;

  return (
    <div className="relative min-w-0 flex-1">
      <Input
        id={id}
        aria-label={id ? undefined : label}
        aria-describedby={describedBy}
        type={isSaved ? 'password' : 'text'}
        value={value}
        onValueChange={onValueChange}
        placeholder={isSaved ? SAVED_PLACEHOLDER : placeholder}
        autoComplete="off"
        className={cn('font-mono', isSaved && 'pr-8')}
      />
      {isSaved && (
        <Icon name="lock" className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-text-tertiary" />
      )}
    </div>
  );
}
