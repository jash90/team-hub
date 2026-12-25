import { createContext, useContext, useState, type FormEvent, type ReactNode } from 'react';

import { api } from '@/api.ts';
import type { E2eStorageNode } from '@/bindings/E2eStorageNode.ts';
import type { E2eStorageNodeCheck } from '@/bindings/E2eStorageNodeCheck.ts';
import type { E2eStorageNodeProbe } from '@/bindings/E2eStorageNodeProbe.ts';
import type { E2eStorageNodes } from '@/bindings/E2eStorageNodes.ts';
import { AskButton, Button, ErrorNote, Field, SettingsCard, SkeletonRows, Tag, copyText, toast, useBusy } from '@/components/ui.tsx';
import { countOf, formatDateTime, formatSize, t } from '@/i18n/index.ts';
import type { Remote } from '@/session.tsx';
import { useRemote } from '@/session.tsx';

import { BASE } from './shared.tsx';
import { STATUS_TEXT, assignment, choiceOf, statusTone, type Choice } from './storage-nodes.ts';

const NODES = `${BASE}/admin/storage-nodes`;
const GB = 1024 ** 3;

const Nodes = createContext<Remote<E2eStorageNodes> | null>(null);

/** Loads the nodes once for the card and every organization's cell of the Storage tab. */
export function StorageNodesProvider({ children }: { children: ReactNode }) {
  const nodes = useRemote(() => api.get<E2eStorageNodes>(NODES), []);

  return <Nodes.Provider value={nodes}>{children}</Nodes.Provider>;
}

function useNodes(): Remote<E2eStorageNodes> | null {
  return useContext(Nodes);
}

/** Where one organization's recordings go: the default, this server's disk, or a node. */
export function OrgStorageNodeCell({ orgId }: { orgId: number }) {
  const nodes = useNodes();
  const [busy, run] = useBusy();
  const data = nodes?.data;
  const org = data?.organizations.find((candidate) => candidate.orgId === orgId);

  if (!nodes || !data || !org) {
    return <span className="muted">—</span>;
  }

  const defaultName = data.nodes.find((node) => node.id === data.defaultNodeId)?.name ?? t('this server’s disk');

  function choose(choice: Choice): void {
    void run(async () => {
      nodes?.set(await api.put<E2eStorageNodes>(`${NODES}/orgs/${orgId}`, assignment(choice)));
    }, t('Saved'));
  }

  return (
    <select className="input" aria-label={t('Recordings kept on')} disabled={busy} value={choiceOf(org)} onChange={(event) => choose(event.target.value as Choice)}>
      <option value="default">{t('Default ({name})', { name: defaultName })}</option>
      <option value="local">{t('This server’s disk')}</option>
      {data.nodes.map((node) => (
        <option key={node.id} value={`node:${node.id}`}>
          {node.name}
        </option>
      ))}
    </select>
  );
}

/**
 * The operator's storage nodes: Linux servers reached over SSH where test recordings are kept
 * instead of on this server's disk, the default for every organization, and a form to add one.
 */
export function StorageNodesCard() {
  const nodes = useNodes();
  const [busy, run] = useBusy();
  const data = nodes?.data;

  function setDefault(value: string): void {
    void run(async () => {
      nodes?.set(await api.put<E2eStorageNodes>(`${NODES}/default`, { nodeId: value === '' ? null : Number(value) }));
    }, t('Saved'));
  }

  return (
    <SettingsCard
      title={t('Storage nodes')}
      lead={t(
        'Linux servers reached over SSH where test recordings are kept instead of on this server’s disk. A recording is uploaded here first, counts against the quota as before, and moves to its node within a minute; screenshots, logs and downloads stay here. While a node cannot be reached, new recordings wait here and those on it cannot be played.',
      )}
    >
      {nodes?.error && !data && <ErrorNote message={nodes.error} />}
      {!data && !nodes?.error && <SkeletonRows rows={2} />}
      {data && nodes && (
        <div className="form">
          <Field label={t('Where recordings go unless an organization has its own choice')}>
            <select className="input" disabled={busy} value={data.defaultNodeId ?? ''} onChange={(event) => setDefault(event.target.value)}>
              <option value="">{t('This server’s disk')}</option>
              {data.nodes.map((node) => (
                <option key={node.id} value={node.id}>
                  {node.name}
                </option>
              ))}
            </select>
          </Field>
          {data.nodes.length === 0 && <p className="muted">{t('No storage node yet.')}</p>}
          {data.nodes.map((node) => (
            <NodeRow key={node.id} node={node} reload={() => void nodes.reload()} />
          ))}
          <AddNode onAdded={() => void nodes.reload()} />
        </div>
      )}
    </SettingsCard>
  );
}

function NodeRow({ node, reload }: { node: E2eStorageNode; reload: () => void }) {
  const [busy, run] = useBusy();

  function act(work: () => Promise<unknown>, done: string): void {
    void run(async () => {
      await work();
      reload();
    }, done);
  }

  function check(): void {
    void run(async () => {
      const checked = await api.post<E2eStorageNodeCheck>(`${NODES}/${node.id}/check`, {});
      reload();

      if (checked.ok) {
        toast(checked.freeBytes === null ? t('The node works.') : t('The node works; {free} free.', { free: formatSize(checked.freeBytes) }));
      } else {
        toast(t('The node does not work: {error}', { error: checked.error ?? '' }), 'error');
      }
    });
  }

  return (
    <div className="e2e-storage-node">
      <div className="e2e-storage-node-head">
        <strong>{node.name}</strong> <Tag tone={statusTone(node.status)}>{t(STATUS_TEXT[node.status])}</Tag>
        {node.isDefault && <Tag tone="blue">{t('Default')}</Tag>}
      </div>
      <div className="mono muted">
        {node.username}@{node.host}:{node.port} {node.rootPath}
      </div>
      <div className="muted">
        {t('Holds {recordings} ({size}); waiting to move here: {moves}, to be removed: {removals}.', {
          recordings: countOf(node.files, 'recording', 'recordings'),
          size: formatSize(node.bytes),
          moves: node.pendingMoves,
          removals: node.pendingRemovals,
        })}
        {node.lastOkAt && ` ${t('Last worked {when}.', { when: formatDateTime(node.lastOkAt) })}`}
      </div>
      {node.lastError && <p className="storage-full">{node.lastError}</p>}
      <div className="muted">
        {t('Host key')}: <span className="mono">{node.hostKeySha256}</span>
      </div>
      {node.status === 'host_key_changed' && node.hostKeySeen && (
        <p className="storage-full">
          {t('The node now shows the host key {fingerprint}. Confirm it only if you know why it changed (the server was reinstalled, say).', { fingerprint: node.hostKeySeen })}{' '}
          <Button size="sm" disabled={busy} onClick={() => act(() => api.put(`${NODES}/${node.id}`, { hostKeySha256: node.hostKeySeen }), t('Saved'))}>
            {t('Confirm the new host key')}
          </Button>
        </p>
      )}
      <Field label={t('Public key: add this line to ~/.ssh/authorized_keys of {user} on the node', { user: node.username })}>
        <span className="copy-row">
          <code className="code-block">{node.publicKey}</code>
          <Button icon="copy" aria-label={t('Copy')} onClick={() => void copyText(node.publicKey)} />
        </span>
      </Field>
      <div className="inline-form">
        <Button size="sm" disabled={busy} onClick={check}>
          {t('Check')}
        </Button>
        <Button size="sm" disabled={busy} onClick={() => act(() => api.put(`${NODES}/${node.id}`, { enabled: !node.enabled }), t('Saved'))}>
          {node.enabled ? t('Switch off') : t('Switch on')}
        </Button>
        <AskButton
          size="sm"
          variant="danger"
          disabled={busy || node.files > 0 || node.pendingRemovals > 0}
          title={node.files > 0 || node.pendingRemovals > 0 ? t('A node that holds recordings cannot be deleted; switch it off instead.') : undefined}
          question={{ title: t('Delete “{name}”?', { name: node.name }), body: t('Its key is deleted with it: to use this node again you add it anew, with a new key or the old one pasted again.'), confirm: t('Delete') }}
          onConfirm={async () => {
            await api.del(`${NODES}/${node.id}`);
            reload();
            toast(t('Deleted'));
          }}
        >
          {t('Delete')}
        </AskButton>
      </div>
    </div>
  );
}

const EMPTY = { name: '', host: '', port: '22', username: '', rootPath: '', reserveGb: '5', privateKey: '' };

/** A node is added in two steps: its host key is probed and shown, and saved once the operator confirms it. */
function AddNode({ onAdded }: { onAdded: () => void }) {
  const [open, setOpen] = useState(false);
  const [form, setForm] = useState(EMPTY);
  const [probed, setProbed] = useState<string | null>(null);
  const [busy, run] = useBusy();
  const field = (name: keyof typeof EMPTY) => ({
    value: form[name],
    onChange: (event: { target: { value: string } }) => {
      setForm({ ...form, [name]: event.target.value });

      // Another address is another host key.
      if (name === 'host' || name === 'port') {
        setProbed(null);
      }
    },
  });

  function probe(): void {
    void run(async () => {
      const answer = await api.post<E2eStorageNodeProbe>(`${NODES}/probe`, { host: form.host, port: Number(form.port) });
      setProbed(answer.hostKeySha256);
    });
  }

  function add(event: FormEvent): void {
    event.preventDefault();

    if (probed === null) {
      return;
    }

    void run(async () => {
      await api.post<E2eStorageNode>(NODES, {
        name: form.name,
        host: form.host,
        port: Number(form.port),
        username: form.username,
        rootPath: form.rootPath,
        reserveBytes: Math.round(Number(form.reserveGb.replace(',', '.')) * GB) || 0,
        hostKeySha256: probed,
        ...(form.privateKey.trim() ? { privateKey: form.privateKey } : {}),
      });
      setForm(EMPTY);
      setProbed(null);
      setOpen(false);
      onAdded();
    }, t('Added: put its public key into authorized_keys on the node, then check it'));
  }

  if (!open) {
    return (
      <div>
        <Button onClick={() => setOpen(true)}>{t('Add a storage node')}</Button>
      </div>
    );
  }

  return (
    <form className="form e2e-storage-node" onSubmit={add}>
      <div className="form-row">
        <Field label={t('Name')}>
          <input className="input" required {...field('name')} />
        </Field>
        <Field label={t('Host')}>
          <input className="input" required placeholder="storage-1.example.com" {...field('host')} />
        </Field>
        <Field label={t('Port')}>
          <input className="input" inputMode="numeric" required {...field('port')} />
        </Field>
      </div>
      <div className="form-row">
        <Field label={t('User')}>
          <input className="input" required placeholder="recordings" {...field('username')} />
        </Field>
        <Field label={t('Folder')} hint={t('An absolute path the user may write to; a folder per run goes inside it.')}>
          <input className="input" required placeholder="/srv/recordings" {...field('rootPath')} />
        </Field>
        <Field label={t('Keep free (GB)')} hint={t('Recordings stop moving to the node before its free space would drop below this.')}>
          <input className="input" inputMode="decimal" {...field('reserveGb')} />
        </Field>
      </div>
      <Field label={t('Private key (optional)')} hint={t('Leave it empty and the server makes a key of its own. A pasted key must be in OpenSSH form, without a passphrase; it is never shown again.')}>
        <textarea className="input input-mono" rows={3} {...field('privateKey')} />
      </Field>
      {probed === null ? (
        <div className="inline-form">
          <Button disabled={busy || form.host.trim() === ''} onClick={probe}>
            {t('Show the host key')}
          </Button>
          <Button disabled={busy} onClick={() => setOpen(false)}>
            {t('Cancel')}
          </Button>
        </div>
      ) : (
        <>
          <p>
            {t('The node shows the host key')} <span className="mono">{probed}</span>.{' '}
            <span className="muted">{t('Compare it with what ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub prints on the node; the server talks to no other.')}</span>
          </p>
          <div className="inline-form">
            <Button type="submit" variant="primary" disabled={busy}>
              {t('Confirm the host key and add the node')}
            </Button>
            <Button disabled={busy} onClick={() => setProbed(null)}>
              {t('Cancel')}
            </Button>
          </div>
        </>
      )}
    </form>
  );
}
