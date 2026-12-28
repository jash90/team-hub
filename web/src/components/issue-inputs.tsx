import { useModules } from '../modules.ts';

/** What a request sends under `ext`: by the id of a module, the values it is to set on the issue. */
export type Ext = Record<string, unknown>;

/** The inputs of the modules that are on in the project, for `ext` of a new issue or of a bulk edit; undefined when nothing is set. */
export function IssueInputs({ projectKey, ext, onChange, bulk = false }: { projectKey: string; ext: Ext | undefined; onChange: (ext: Ext | undefined) => void; bulk?: boolean }) {
  return useModules(projectKey).map(({ id, issueInputs: Inputs }) => {
    if (!Inputs) {
      return null;
    }

    const { [id]: value, ...others } = ext ?? {};

    function set(next: unknown): void {
      const all = next === undefined ? others : { ...others, [id]: next };
      onChange(Object.keys(all).length > 0 ? all : undefined);
    }

    // Another project's inputs start anew.
    return <Inputs key={`${id} ${projectKey}`} projectKey={projectKey} value={value} onChange={set} bulk={bulk} />;
  });
}
