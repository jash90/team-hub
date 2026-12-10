import type { AgentEngine } from '@/bindings/AgentEngine.ts';
import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentRunChoice } from '@/bindings/AgentRunChoice.ts';
import { ErrorNote, Field } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';

import { engineLabel, engineModels, samePair, type PairOption } from './engines.ts';
import { ModelPicker } from './model-picker.tsx';
import { providerLabel } from './models.ts';

type EngineFieldsProps = {
  /** The pairs there are, in the server's order. */
  pairs: { engine: AgentEngine; provider: AgentProvider }[];
  /** Which can be picked now, and why not; absent: every pair (a default, set apart from any run). */
  options?: PairOption[];
  value: AgentRunChoice;
  onChange: (choice: AgentRunChoice) => void;
  /** The model the pair gets when none is picked. */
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
      <Field label={t('Engine')} hint={t('The program the runner carries the run out with.')}>
        <div className="agents-engines" role="radiogroup" aria-label={t('Engine')}>
          {engines.map((engine) => (
            <label key={engine} className="agents-where">
              <input type="radio" name={`${name}-engine`} checked={value.engine === engine} disabled={disabled} onChange={() => pickEngine(engine)} />
              <span>
                <strong>{engineLabel(engine)}</strong>
              </span>
            </label>
          ))}
        </div>
      </Field>
      <Field label={t('Model provider')} hint={t('Whose models the engine uses, and whose key pays for them.')}>
        <div className="agents-engines" role="radiogroup" aria-label={t('Model provider')}>
          {providers.map(({ engine, provider }) => {
            const option = optionOf(engine, provider);
            const blocked = option !== undefined && !option.available;

            return (
              <label key={provider} className={blocked ? 'agents-where agents-where-off' : 'agents-where'}>
                <input
                  type="radio"
                  name={`${name}-provider`}
                  checked={value.provider === provider}
                  disabled={disabled || (blocked && value.provider !== provider)}
                  onChange={() => onChange({ engine, provider, model: null })}
                />
                <span>
                  <strong>{providerLabel(provider)}</strong>
                  {option?.reason && <span className="muted">{t(option.reason.phrase, option.reason.values)}</span>}
                </span>
              </label>
            );
          })}
        </div>
      </Field>
      <Field label={t('Model')} hint={t('Only the models the engine can use with this provider are listed.')}>
        <ModelPicker
          provider={value.provider}
          models={engineModels(value.engine, value.provider, models)}
          value={value.model}
          orgDefault={defaultModel}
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
