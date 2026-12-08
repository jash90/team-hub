// What an import from Jira asks the server for, from the settings page and from the New project
// dialog. Kept free of JSX and of runtime imports so that `npm test` can read it.
import type { JiraImportMode } from '@/bindings/JiraImportMode.ts';
import type { JiraImportRequest } from '@/bindings/JiraImportRequest.ts';
import type { JiraLocalProject } from '@/bindings/JiraLocalProject.ts';
import type { JiraMapping } from '@/bindings/JiraMapping.ts';
import type { JiraReport } from '@/bindings/JiraReport.ts';

export type ImportOptions = { intoExisting: boolean; overwriteLocal: boolean; full: boolean };

export const NO_OPTIONS: ImportOptions = { intoExisting: false, overwriteLocal: false, full: false };

/**
 * The body of `POST /api/m/jira/import`. Without a mode (the settings page) the project stays tied
 * to Jira as before; `copy` lets go of the tie when the import is done, `sync` switches sending
 * changes to Jira on.
 */
export function importRequest(projectKey: string, options: ImportOptions, mapping: JiraMapping, mode: JiraImportMode | null): JiraImportRequest {
  return mode ? { projectKey, ...options, mapping, mode } : { projectKey, ...options, mapping };
}

/** Only Jira Cloud takes changes, so only a project there can be kept in sync. */
export function canKeepInSync(deployment: string): boolean {
  return deployment === 'cloud';
}

/** A project of that key exists here and was not imported: it is written into only when asked to. */
export function needsConsent(local: JiraLocalProject | null, options: ImportOptions): boolean {
  return local !== null && !local.importedAt && !options.intoExisting;
}

/** An import that is done left issues out: the New project dialog shows which before the project opens. */
export function leftOut(report: Pick<JiraReport, 'failed' | 'skipped'>): boolean {
  return report.failed.length > 0 || report.skipped.length > 0;
}
