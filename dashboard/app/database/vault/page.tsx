"use client";

import "../../admin.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Menu, Pill, Secret, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type S = { id: string; name: string | null; description: string; key_id: string | null; created_at: number; updated_at: number };
type Body = { secrets: S[] };
type K = { id: string; status: "active" | "retiring" | "retired"; created_at: number; retired_at: number | null; secrets: number };
type Rotation = { state: "idle" | "running" | "stopped"; remaining: number; resealed: number; unreadable: string[]; error: string | null; started_at: number | null; finished_at: number | null };
type Keys = { keys: K[]; rotation: Rotation; resumed?: boolean };
const TONE: Record<K["status"], string> = { active: "ok-p", retiring: "info-p", retired: "" };

/** The largest value the server takes. */
const MAX = 64 * 1024;

export default function Vault() {
  const { admin } = useCan();
  const st = useApi<Body>("/platform/v1/vault/secrets");
  const toast = useToast();
  const confirm = useConfirm();
  const [editing, setEditing] = useState<S | "new" | null>(null);
  const [shown, setShown] = useState<{ s: S; value: string } | null>(null);
  const list = st.data?.secrets ?? [];
  const [polling, setPolling] = useState(false);
  const ks = useApi<Keys>(admin ? "/platform/v1/vault/keys" : null, polling ? 1000 : undefined);
  const rot = ks.data?.rotation;
  const running = rot?.state === "running";
  // poll while a rotation runs, and once more after it ends
  if (ks.data && polling !== running) setPolling(running);
  const [rotating, setRotating] = useState(false);

  const rotate = async () => {
    const resume = rot?.state === "stopped";
    if (!resume) {
      const ok = await confirm({
        title: "Rotate the vault key?",
        body: "A new key becomes active and every secret is sealed again with it, in the background. Reads keep working throughout. The old key is retired, its material removed, once no secret uses it.",
        ok: "Rotate key",
      });
      if (!ok) return;
    }
    setRotating(true);
    try {
      await api<Keys>("/platform/v1/vault/keys/rotate", { method: "POST" });
      toast.ok(resume ? "Rotation resumed" : "Rotation started");
      setPolling(true);
      void ks.reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setRotating(false);
    }
  };

  const reveal = async (s: S) => {
    try {
      const r = await api<{ decrypted_secret: string }>(`/platform/v1/vault/secrets/${s.id}/reveal`, { method: "POST" });
      setShown({ s, value: r.decrypted_secret });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (s: S) => {
    const label = s.name ?? s.id;
    const ok = await confirm({
      title: `Delete ${label}?`,
      body: "Its value is gone for good, and anything that reads it from vault.decrypted_secrets gets nothing. This can't be undone.",
      ok: "Delete secret",
      danger: true,
      type: s.name ?? undefined,
    });
    if (!ok) return;
    try {
      await api(`/platform/v1/vault/secrets/${s.id}`, { method: "DELETE" });
      toast.ok(`${label} deleted`);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Vault"
        info={
          <>
            Secrets kept encrypted in the database. Read them in SQL from <code>vault.decrypted_secrets</code> (the service role, or a role you grant it). Values are never listed.
          </>
        }
        facts={st.data && <Fact label="Secrets">{num(list.length)}</Fact>}
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void st.reload()} />
        {admin && (
          <Btn icon="key" disabled={rotating || running || !ks.data} onClick={() => void rotate()}>
            {running ? "Rotating" : rot?.state === "stopped" ? "Resume rotation" : "Rotate key"}
          </Btn>
        )}
        {admin && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>New secret</Btn>}
      </ConsoleHead>
      <Failed error={st.error} what="the vault" />
      {admin && <KeysCard k={ks.data} error={ks.error} />}
      <Card title="Secrets" count={st.data ? num(list.length) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Secrets">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Name</th><th>Description</th><th>Changed</th><th>Made</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!st.data && !st.error ? (
              <LoadingRows cols={5} rows={2} />
            ) : (
              <tbody>
                {list.map((s) => (
                  <tr key={s.id}>
                    <td>
                      <b className="mono">{s.name ?? <span className="muted">no name</span>}</b>
                      <div className="sub muted mono">{s.id}</div>
                    </td>
                    <td>{s.description || <span className="muted">none</span>}</td>
                    <td className="muted" title={when(s.updated_at)}>{ago(s.updated_at)}</td>
                    <td className="muted" title={when(s.created_at)}>{ago(s.created_at)}</td>
                    <td className="ad-acts" style={{ whiteSpace: "nowrap" }}>
                      {admin && (
                        <Tip label="Reveal value" side="top">
                          <Btn kind="ghost" iconOnly icon="eye" aria-label={`Reveal ${s.name ?? s.id}`} onClick={() => void reveal(s)} />
                        </Tip>
                      )}
                      {admin && (
                        <Menu
                          label={`${s.name ?? s.id} actions`}
                          trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${s.name ?? s.id}`} />}
                          items={[
                            { label: "Reveal", icon: "eye", onSelect: () => void reveal(s) },
                            { label: "Edit", icon: "edit", onSelect: () => setEditing(s) },
                            "sep" as const,
                            { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(s) },
                          ]}
                        />
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
        {st.data && !list.length && (
          <Empty icon="key" title="No secrets yet">
            {admin ? "Add one here, or in SQL: select vault.create_secret('value', 'name');" : "An admin can add one."}
          </Empty>
        )}
      </Card>
      {editing && (
        <Edit
          s={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={(s, made) => {
            setEditing(null);
            void st.reload();
            toast.ok(`${s.name ?? s.id} ${made ? "saved" : "changed"}`);
          }}
        />
      )}
      {shown && (
        <Sheet
          open
          onClose={() => setShown(null)}
          title={shown.s.name ?? shown.s.id}
          foot={<><Cli cmd={`select decrypted_secret from vault.decrypted_secrets where id = '${shown.s.id}';`} /><span className="sp" /><Btn onClick={() => setShown(null)}>Close</Btn></>}
        >
          <Callout tone="info" title="Revealing is logged">This view of the value is in the audit log under your name.</Callout>
          {shown.value ? <Secret value={shown.value} label="the value" /> : <p className="muted">The value is empty.</p>}
        </Sheet>
      )}
    </Frame>
  );
}

function KeysCard({ k, error }: { k: Keys | undefined; error: any }) {
  const rot = k?.rotation;
  const active = k?.keys.find((x) => x.status === "active");
  const moved = active?.secrets ?? 0;
  const total = moved + (rot?.remaining ?? 0);
  const live = rot && rot.state !== "idle";
  return (
    <>
      <Failed error={error} what="the vault's keys" />
      <Card
        title="Keys"
        count={k ? num(k.keys.length) : undefined}
        info={<>New values are sealed with the active key. Rotating makes a new one active, seals every secret again with it in the background, then retires the old key and removes its material. Reads keep working throughout.</>}
        flush
      >
        {live && rot && (
          <div className="ov-card-b vk-rot">
            {rot.state === "running" ? (
              <>
                <div className="vk-line">
                  <span>Sealing secrets with the new key</span>
                  <b className="num">{num(moved)} of {num(total)}</b>
                </div>
                <div className="vk-prog" role="progressbar" aria-valuemin={0} aria-valuemax={total} aria-valuenow={moved} aria-label="Secrets moved to the new key">
                  <i style={{ width: `${total ? (moved / total) * 100 : 100}%` }} />
                </div>
              </>
            ) : (
              <Callout tone={rot.error ? "bad" : "warn"} title={`Rotation stopped with ${num(rot.remaining)} secret${rot.remaining === 1 ? "" : "s"} left on the old key`}>
                {rot.error ?? "It was interrupted, or is running on another server. Resume it to finish."}
                {rot.unreadable.length > 0 && (
                  <div className="sub mono">{rot.unreadable.slice(0, 5).join(", ")}{rot.unreadable.length > 5 ? ` and ${num(rot.unreadable.length - 5)} more` : ""}</div>
                )}
              </Callout>
            )}
          </div>
        )}
        <div className="scroll" tabIndex={0} role="region" aria-label="Keys">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Key</th><th>Status</th><th>Secrets</th><th>Made</th><th>Retired</th></tr>
            </thead>
            {!k && !error ? (
              <LoadingRows cols={5} rows={1} />
            ) : (
              <tbody>
                {(k?.keys ?? []).slice().reverse().map((x) => (
                  <tr key={x.id}>
                    <td className="mono">{x.id}</td>
                    <td><Pill tone={TONE[x.status]}>{x.status}</Pill></td>
                    <td className="num">{num(x.secrets)}</td>
                    <td className="muted" title={when(x.created_at)}>{ago(x.created_at)}</td>
                    <td className="muted" title={x.retired_at ? when(x.retired_at) : undefined}>{x.retired_at ? ago(x.retired_at) : "—"}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
      </Card>
    </>
  );
}

function Edit({ s, onClose, onSaved }: { s: S | null; onClose: () => void; onSaved: (s: S, made: boolean) => void }) {
  const [name, setName] = useState(s?.name ?? "");
  const [description, setDescription] = useState(s?.description ?? "");
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const big = new TextEncoder().encode(value).length > MAX;
  const valid = name.trim().length > 0 && !big && (s ? true : value.length > 0);
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setErr(null);
    try {
      let out: S;
      if (s) {
        const body: Record<string, string> = {};
        if (name.trim() !== (s.name ?? "")) body.name = name.trim();
        if (description !== s.description) body.description = description;
        if (value) body.secret = value;
        if (!Object.keys(body).length) return onClose();
        out = await api<S>(`/platform/v1/vault/secrets/${s.id}`, { method: "PATCH", body });
      } else {
        out = await api<S>("/platform/v1/vault/secrets", { method: "POST", body: { name: name.trim(), description, secret: value } });
      }
      setValue("");
      onSaved(out, !s);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open
      onClose={onClose}
      title={s ? `Edit ${s.name ?? s.id}` : "New secret"}
      foot={<><Cli cmd={s ? `PATCH /platform/v1/vault/secrets/${s.id}` : "POST /platform/v1/vault/secrets"} /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !valid} onClick={() => void submit()}>{busy ? "Saving" : s ? "Save changes" : "Add secret"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't save it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value)} placeholder="stripe_secret_key" required data-autofocus maxLength={256} />
          <small>Unique. Read it in SQL with <code>where name = &apos;{name.trim() || "..."}&apos;</code>.</small>
        </label>
        <label className="fl">
          <span>Description</span>
          <input className="in" value={description} onChange={(e) => setDescription(e.target.value)} placeholder="What it is for" maxLength={1024} />
        </label>
        <label className="fl">
          <span>{s ? "New value" : "Value"}</span>
          <textarea className="in mono" rows={3} value={value} onChange={(e) => setValue(e.target.value)} autoComplete="off" spellCheck={false} aria-invalid={big} required={!s} />
          <small>{big ? "At most 64 KB." : s ? "Leave empty to keep the current value." : "Stored encrypted. Only admins can reveal it here."}</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
