import type { AgentEngine } from '@/bindings/AgentEngine.ts';
import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentRunChoice } from '@/bindings/AgentRunChoice.ts';
import { ErrorNote, Field } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';

import { engineLabel, engineModels, samePair, type PairOption, type PairReason } from './engines.ts';
import { ModelPicker } from './model-picker.tsx';
import { providerLabel } from './models.ts';

type EngineFieldsProps = {
  /** The pairs there are, in the server's order. */
  pairs: { engine: AgentEngine; provider: AgentProvider }[];
  /** Which can be picked now, and why not; absent: every pair (a default, set apart from any run). */
  options?: PairOption[];
  value: AgentRunChoice;
  onChange: (choice: AgentRunChoice) => void;
  /** The model the pair likely gets when none is picked: the run then names none, and the runner picks it. */
  defaultModel: string | undefined;
  /** The provider's models, before they are narrowed to what the engine can use. */
  models: AgentModel[];
  modelsError: string | null;
  onRefresh?: () => void;
  refreshing?: boolean;
  refreshNote?: string | null;
  disabled?: boolean;
  /** Tells apart the radio groups of two pickers on one page. */
  name: string;
};

/**
 * The engine, the model provider and the model of a run in code (TEAM-39). A pair that cannot be
 * picked now is shown greyed out with the reason; the model list holds only what the engine can
 * use with the provider.
 */
export function EngineFields({ pairs, options, value, onChange, defaultModel, models, modelsError, onRefresh, refreshing, refreshNote, disabled, name }: EngineFieldsProps) {
  const engines = [...new Set(pairs.map((pair) => pair.engine))];
  const optionOf = (engine: AgentEngine, provider: AgentProvider) => options?.find((option) => samePair(option, { engine, provider }));
  const providers = pairs.filter((pair) => pair.engine === value.engine);

  function pickEngine(engine: AgentEngine): void {
    const offered = pairs.filter((pair) => pair.engine === engine);
    const first = offered.find((pair) => optionOf(pair.engine, pair.provider)?.available ?? true) ?? offered[0];

    if (first) {
      onChange({ engine, provider: first.provider, model: null });
    }
  }

  return (
    <>
      {/* Not a Field: its <label> would wrap the radios, so a click on the caption picked the first one. */}
      <div className="field">
        <span className="field-label" id={`${name}-engine-label`}>
          {t('Engine')}
        </span>
        <div className="agents-engines" role="radiogroup" aria-labelledby={`${name}-engine-label`} aria-describedby={`${name}-engine-hint`}>
          {engines.map((engine) => (
            <label key={engine} className="agents-where">
              <input type="radio" name={`${name}-engine`} checked={value.engine === engine} disabled={disabled} onChange={() => pickEngine(engine)} />
              <span>
                <strong>{engineLabel(engine)}</strong>
              </span>
            </label>
          ))}
        </div>
        <span className="field-hint" id={`${name}-engine-hint`}>
          {t('The program the runner carries the run out with.')}
        </span>
      </div>
      <div className="field">
        <span className="field-label" id={`${name}-provider-label`}>
          {t('Model provider')}
        </span>
        <div className="agents-engines" role="radiogroup" aria-labelledby={`${name}-provider-label`} aria-describedby={`${name}-provider-hint`}>
          {providers.map(({ engine, provider }) => {
            const option = optionOf(engine, provider);
            const blocked = option !== undefined && !option.available;
            const picked = value.provider === provider;

            return (
              <label key={provider} className={blocked ? 'agents-where agents-where-off' : 'agents-where'}>
                <input
                  type="radio"
                  name={`${name}-provider`}
                  checked={picked}
                  disabled={disabled || (blocked && !picked)}
                  onChange={() => onChange({ engine, provider, model: null })}
                />
                <span>
                  <strong>{providerLabel(provider)}</strong>
                  {/* The reason of the pair picked is given under the picker, by whoever holds the run back. */}
                  {option?.reason && !picked && (
                    <span className="muted">
                      <PairReasonNote reason={option.reason} />
                    </span>
                  )}
                </span>
              </label>
            );
          })}
        </div>
        <span className="field-hint" id={`${name}-provider-hint`}>
          {t('Whose models the engine uses, and whose key pays for them.')}
        </span>
      </div>
      <Field label={t('Model')} hint={t('Only the models the engine can use with this provider are listed.')}>
        <ModelPicker
          provider={value.provider}
          models={engineModels(value.engine, value.provider, models)}
          value={value.model}
          orgDefault={defaultModel}
          defaultLabel={t('The runner’s default')}
          onChange={(model) => onChange({ ...value, model })}
          onRefresh={onRefresh}
          refreshing={refreshing}
          refreshNote={refreshNote}
          disabled={disabled}
          label={t('Model')}
        />
        {modelsError && <ErrorNote message={modelsError} />}
      </Field>
    </>
  );
}

/** Why a pair cannot be picked now, with the link to where it is put right. */
export function PairReasonNote({ reason }: { reason: PairReason }) {
  return (
    <>
      {t(reason.phrase, reason.values)}
      {reason.fix === 'keys' && (
        <>
          {' '}
          <Link href="/settings/keys">{t('Add it in Settings → My keys')}</Link>
        </>
      )}
      {reason.fix === 'runners' && (
        <>
          {' '}
          <Link href="/runners">{t('See the runners')}</Link>
        </>
      )}
    </>
  );
}
