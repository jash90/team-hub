// Storage nodes as the operator's Storage tab shows and sets them (`storage-nodes.tsx`), and the
// one thing the player needs of them: why a recording on a node that is down cannot be played.
// This file imports nothing that renders, so a test loads it as it is.

import type { E2eOrgStorageNode } from '@/bindings/E2eOrgStorageNode.ts';
import type { E2eStorageNodeStatus } from '@/bindings/E2eStorageNodeStatus.ts';

/** Where an organization's recordings go, as one value of a select: the default, the data directory, or a node. */
export type Choice = 'default' | 'local' | `node:${number}`;

export function choiceOf(org: Pick<E2eOrgStorageNode, 'ownChoice' | 'nodeId'>): Choice {
  if (!org.ownChoice) {
    return 'default';
  }

  return org.nodeId === null ? 'local' : `node:${org.nodeId}`;
}

/** What `PUT /admin/storage-nodes/orgs/{id}` takes for a choice. */
export function assignment(choice: Choice): { followDefault: boolean; nodeId: number | null } {
  if (choice === 'default') {
    return { followDefault: true, nodeId: null };
  }

  return { followDefault: false, nodeId: choice === 'local' ? null : Number(choice.slice('node:'.length)) };
}

export const STATUS_TEXT: Record<E2eStorageNodeStatus, string> = {
  // Not "Working": the agents module has that word for runs under way ("W toku"), and one
  // Polish table serves every module.
  ok: 'Works',
  unchecked: 'Not checked yet',
  failing: 'Not working',
  host_key_changed: 'Host key changed',
  disabled: 'Switched off',
};

export function statusTone(status: E2eStorageNodeStatus): 'green' | 'neutral' | 'amber' | 'red' {
  switch (status) {
    case 'ok':
      return 'green';
    case 'failing':
      return 'amber';
    case 'host_key_changed':
      return 'red';
    default:
      return 'neutral';
  }
}

/**
 * Why a recording cannot be played, from the server's answer to it: the message of a 503 saying
 * that the storage node it is on cannot be reached; none for anything else (a damaged file, a
 * format the browser does not play).
 */
export function unreachableNode(status: number, body: unknown): string | null {
  if (status !== 503 || typeof body !== 'object' || body === null) {
    return null;
  }

  const error = (body as { error?: { code?: unknown; message?: unknown } }).error;

  return error?.code === 'storage_node_unreachable' && typeof error.message === 'string' ? error.message : null;
}
