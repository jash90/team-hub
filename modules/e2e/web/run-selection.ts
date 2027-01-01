import type { E2eBranch } from '@/bindings/E2eBranch.ts';

export type Target = { ref: string; sha: string | null };
type Selection = {
  branch: E2eBranch | null;
  target: Target | null;
  onRunner: string | null;
  chosen: ReadonlySet<string>;
  useKnown: boolean;
  round: number;
};

type Action =
  | { type: 'branch'; branch: E2eBranch }
  | { type: 'ref'; ref: string }
  | { type: 'runner'; id: string | null }
  | { type: 'choose'; tests: ReadonlySet<string> }
  | { type: 'known' }
  | { type: 'retry' };

export function initialSelection(onRunner: string | null): Selection {
  return { branch: null, target: null, onRunner, chosen: new Set(), useKnown: false, round: 0 };
}

export function selectRun(state: Selection, action: Action): Selection {
  switch (action.type) {
    case 'branch':
      return { ...initialSelection(state.onRunner), round: state.round, branch: action.branch, target: { ref: action.branch.name, sha: action.branch.sha } };
    case 'ref':
      return { ...initialSelection(state.onRunner), round: state.round, target: { ref: action.ref, sha: null } };
    case 'runner':
      return { ...state, onRunner: action.id };
    case 'choose':
      return { ...state, chosen: action.tests };
    case 'known':
      return { ...state, useKnown: true };
    case 'retry':
      return { ...state, round: state.round + 1 };
  }
}
