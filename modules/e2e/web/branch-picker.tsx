import { useState } from "react";

import type { E2eBranch } from "@/bindings/E2eBranch.ts";
import { Icon } from "@/components/icon.tsx";
import { Tag } from "@/components/ui.tsx";
import { t } from "@/i18n/index.ts";

/** Branches shown at once; a search narrows the rest. */
const SHOWN = 60;

/**
 * The repository’s branches to pick one from: the default first, a search to find the others.
 * The picked one stays on top, with the commit it points at.
 */
export function BranchPicker({
  branches,
  defaultBranch,
  value,
  onChange,
  truncated,
}: {
  branches: E2eBranch[];
  defaultBranch: string | null;
  value: E2eBranch | null;
  onChange: (branch: E2eBranch) => void;
  truncated: boolean;
}) {
  const [search, setSearch] = useState("");
  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  const matching = branches.filter((branch) =>
    words.every((word) => branch.name.toLowerCase().includes(word)),
  );
  const shown = matching.slice(0, SHOWN);

  return (
    <div className="e2e-branches">
      <div className="filter-search e2e-search">
        <Icon name="search" />
        <input
          className="input"
          type="search"
          placeholder={t("Find a branch")}
          aria-label={t("Find a branch")}
          value={search}
          onChange={(event) => setSearch(event.target.value)}
        />
      </div>
      {shown.length === 0 ? (
        <p className="muted e2e-pick-none">{t("No branch matches.")}</p>
      ) : (
        <ul
          className="e2e-branch-list"
          role="listbox"
          aria-label={t("Branches")}
        >
          {shown.map((branch) => {
            const picked = value?.name === branch.name;

            return (
              <li key={branch.name} role="option" aria-selected={picked}>
                <button
                  type="button"
                  className={
                    picked
                      ? "e2e-branch-opt e2e-branch-opt-on"
                      : "e2e-branch-opt"
                  }
                  onClick={() => onChange(branch)}
                >
                  <Icon name={picked ? "check" : "branch"} size={13} />
                  <span className="mono e2e-branch-name">{branch.name}</span>
                  {branch.name === defaultBranch && (
                    <Tag tone="neutral">{t("default")}</Tag>
                  )}
                  <span className="mono muted e2e-branch-sha">
                    {branch.sha.slice(0, 7)}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
      {(matching.length > shown.length || truncated) && (
        <p className="muted e2e-pick-filter">
          {t("{shown} of {count} branches shown. Type to find the others.", {
            shown: shown.length,
            count: truncated ? `${matching.length}+` : matching.length,
          })}
        </p>
      )}
    </div>
  );
}
