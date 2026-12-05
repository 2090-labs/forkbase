"use client";

import "../../platform-a.css";
import "../../admin.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, LoadingRows, Pill, Select, Sheet, Toggle, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api, AuthSettings, SsoProvider } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num } from "@/lib/format";

type Draft = {
  type: "saml" | "oidc";
  source: "url" | "xml";
  metadata_url: string;
  metadata_xml: string;
  issuer: string;
  client_id: string;
  client_secret: string;
  scopes: string;
  domains: string;
  email_attr: string;
  name_attr: string;
  resource_id: string;
};

const blank: Draft = {
  type: "saml",
  source: "url",
  metadata_url: "",
  metadata_xml: "",
  issuer: "",
  client_id: "",
  client_secret: "",
  scopes: "",
  domains: "",
  email_attr: "",
  name_attr: "",
  resource_id: "",
};

const splitDomains = (s: string) => s.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean);
const label = (p: SsoProvider) => (p.type === "saml" ? p.saml?.entity_id : p.oidc?.issuer) ?? p.id;

export default function SsoPage() {
  const list = useApi<{ items: SsoProvider[] }>("/auth/v1/admin/sso/providers");
  const settings = useApi<AuthSettings>("/auth/v1/admin/settings");
  const { admin } = useCan();
  const [editing, setEditing] = useState<SsoProvider | "new" | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const items = list.data?.items ?? [];

  const toggle = async (p: SsoProvider) => {
    try {
      await api(`/auth/v1/admin/sso/providers/${p.id}`, { method: "PUT", body: { disabled: !p.disabled } });
      await list.reload();
      toast.ok(p.disabled ? "Turned on" : "Turned off");
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (p: SsoProvider) => {
    const ok = await confirm({
      title: `Remove ${label(p)}?`,
      body: "People stop signing in through it. Their accounts stay; they can sign in another way, or through a provider added again for their domain.",
      ok: "Remove",
      danger: true,
    });
    if (!ok) return;
    try {
      await api(`/auth/v1/admin/sso/providers/${p.id}`, { method: "DELETE" });
      await list.reload();
      toast.ok("Removed");
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const sp = settings.data;
  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />}>
      <ConsoleHead
        title="Single sign-on"
        info="A company's identity provider (Okta, Entra ID, Google Workspace, ...) signs its people in, by SAML 2.0 or OpenID Connect. Apps call signInWithSSO({ domain })."
        facts={list.data ? <Fact label="Providers">{num(items.length)}</Fact> : undefined}
      >
        {admin && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>Add provider</Btn>}
      </ConsoleHead>
      <Failed error={list.error} what="the SSO providers" />
      <Card title="Providers" count={list.data ? num(items.length) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="SSO providers">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Identity provider</th><th>Type</th><th>Domains</th><th>Status</th><th>Added</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!list.data && !list.error ? (
              <LoadingRows cols={6} rows={2} />
            ) : (
              <tbody>
                {items.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <div className="mono ellipsis" style={{ maxWidth: 360 }}>{label(p)}</div>
                      {p.resource_id && <div className="muted mono">{p.resource_id}</div>}
                    </td>
                    <td>{p.type === "saml" ? "SAML" : "OIDC"}</td>
                    <td className="mono">{p.domains.map((d) => d.domain).join(", ") || <span className="muted">none</span>}</td>
                    <td>{p.disabled ? <Pill>off</Pill> : <Pill tone="ok-p">on</Pill>}</td>
                    <td className="muted">{ago(p.created_at)}</td>
                    <td>
                      {admin && (
                        <div className="gap2" style={{ justifyContent: "flex-end", flexWrap: "nowrap" }}>
                          <Btn small kind="ghost" icon="edit" onClick={() => setEditing(p)}>Edit</Btn>
                          <Btn small kind="ghost" onClick={() => void toggle(p)}>{p.disabled ? "Turn on" : "Turn off"}</Btn>
                          <Btn small kind="ghost" iconOnly icon="trash" aria-label={`Remove ${label(p)}`} onClick={() => void remove(p)} />
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
        {list.data && !items.length && (
          <Empty icon="lock" title="No SSO providers">
            {admin ? "Add a company's identity provider, with the email domains it signs in." : "An admin can add one."}
          </Empty>
        )}
      </Card>
      {sp && (
        <Card title="For the identity provider" flush>
          <Info label="SAML entity id and metadata" value={sp.saml.metadata_url} desc="Most providers read everything from this address." />
          <Info label="SAML ACS (reply) URL" value={sp.saml.acs_url} />
          <Info label="OIDC redirect URI" value={sp.oidc_redirect_uri} />
        </Card>
      )}
      {editing && (
        <Edit
          provider={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={async (msg) => {
            setEditing(null);
            await list.reload();
            toast.ok(msg);
          }}
        />
      )}
    </Frame>
  );
}

function Info({ label, value, desc }: { label: string; value: string; desc?: string }) {
  return (
    <div className="set-row pa-row">
      <div>
        <b>{label}</b>
        {desc && <p>{desc}</p>}
      </div>
      <div className="pa-ctl">
        <div className="gap2" style={{ flexWrap: "nowrap" }}><code className="inline ellipsis">{value}</code><Copy text={value} label={`Copy the ${label}`} /></div>
      </div>
    </div>
  );
}

function draftOf(p: SsoProvider | null): Draft {
  if (!p) return blank;
  const keys = p.saml?.attribute_mapping?.keys ?? {};
  return {
    ...blank,
    type: p.type,
    source: p.saml?.metadata_url ? "url" : "xml",
    metadata_url: p.saml?.metadata_url ?? "",
    issuer: p.oidc?.issuer ?? "",
    client_id: p.oidc?.client_id ?? "",
    scopes: p.oidc?.scopes ?? "",
    domains: p.domains.map((d) => d.domain).join(", "),
    email_attr: keys.email?.name ?? "",
    name_attr: keys.name?.name ?? "",
    resource_id: p.resource_id ?? "",
  };
}

function Edit({ provider, onClose, onSaved }: { provider: SsoProvider | null; onClose: () => void; onSaved: (msg: string) => void }) {
  const [d, setD] = useState<Draft>(() => draftOf(provider));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const set = (x: Partial<Draft>) => setD((o) => ({ ...o, ...x }));
  const saml = d.type === "saml";
  const ready = saml ? (d.source === "url" ? !!d.metadata_url.trim() || !!provider : !!d.metadata_xml.trim() || !!provider) : !!d.issuer.trim() && !!d.client_id.trim();

  const save = async () => {
    if (!ready || busy) return;
    setBusy(true);
    setErr(null);
    const body: Record<string, any> = { domains: splitDomains(d.domains), resource_id: d.resource_id.trim() };
    if (!provider) body.type = d.type;
    if (saml) {
      if (d.source === "url" && d.metadata_url.trim() && d.metadata_url.trim() !== provider?.saml?.metadata_url) body.metadata_url = d.metadata_url.trim();
      if (d.source === "xml" && d.metadata_xml.trim()) body.metadata_xml = d.metadata_xml.trim();
      const keys: Record<string, any> = { ...(provider?.saml?.attribute_mapping?.keys ?? {}) };
      if (d.email_attr.trim()) keys.email = { name: d.email_attr.trim() };
      else delete keys.email;
      if (d.name_attr.trim()) keys.name = { name: d.name_attr.trim() };
      else delete keys.name;
      body.attribute_mapping = { keys };
    } else {
      body.issuer = d.issuer.trim();
      body.client_id = d.client_id.trim();
      if (d.client_secret) body.client_secret = d.client_secret;
      body.scopes = d.scopes.trim();
    }
    try {
      if (provider) await api(`/auth/v1/admin/sso/providers/${provider.id}`, { method: "PUT", body });
      else await api("/auth/v1/admin/sso/providers", { method: "POST", body });
      onSaved(provider ? "Saved" : "Provider added");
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
      title={provider ? `Edit ${label(provider)}` : "Add an SSO provider"}
      foot={
        <>
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={!ready || busy} onClick={() => void save()}>{busy ? "Saving…" : provider ? "Save" : "Add"}</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Not saved">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        {!provider && (
          <div className="fl">
            <span>Type</span>
            <Select
              label="Type"
              value={d.type}
              onChange={(v) => set({ type: v as Draft["type"] })}
              options={[
                { value: "saml", label: "SAML 2.0 · Okta, Entra ID, Google Workspace, ADFS" },
                { value: "oidc", label: "OpenID Connect · any OIDC provider" },
              ]}
            />
          </div>
        )}
        {saml ? (
          <>
            <div className="fl">
              <span>Metadata</span>
              <Toggle checked={d.source === "xml"} onChange={(v) => set({ source: v ? "xml" : "url" })}>Paste the XML instead of a URL</Toggle>
            </div>
            {d.source === "url" ? (
              <label className="fl">
                <span>Metadata URL</span>
                <input className="in mono" value={d.metadata_url} onChange={(e) => set({ metadata_url: e.target.value })} placeholder="https://idp.example.com/app/metadata" data-autofocus />
                <small>Read once when saved: save again to read it anew.</small>
              </label>
            ) : (
              <label className="fl">
                <span>Metadata XML</span>
                <textarea className="in mono" rows={6} spellCheck={false} value={d.metadata_xml} onChange={(e) => set({ metadata_xml: e.target.value })} placeholder={provider ? "Paste to replace" : "<md:EntityDescriptor ..."} />
              </label>
            )}
            <label className="fl">
              <span>Email attribute</span>
              <input className="in mono" value={d.email_attr} onChange={(e) => set({ email_attr: e.target.value })} placeholder="email, mail, or the NameID" />
            </label>
            <label className="fl">
              <span>Name attribute</span>
              <input className="in mono" value={d.name_attr} onChange={(e) => set({ name_attr: e.target.value })} placeholder="displayName, name" />
            </label>
          </>
        ) : (
          <>
            <label className="fl">
              <span>Issuer</span>
              <input className="in mono" value={d.issuer} onChange={(e) => set({ issuer: e.target.value })} placeholder="https://acme.okta.com" data-autofocus />
              <small>Its /.well-known/openid-configuration is read.</small>
            </label>
            <label className="fl">
              <span>Client id</span>
              <input className="in mono" value={d.client_id} onChange={(e) => set({ client_id: e.target.value })} />
            </label>
            <label className="fl">
              <span>Client secret</span>
              <input
                className="in mono"
                type="password"
                autoComplete="new-password"
                value={d.client_secret}
                onChange={(e) => set({ client_secret: e.target.value })}
                placeholder={provider?.oidc?.has_client_secret ? "saved · type to replace" : "not set"}
              />
            </label>
            <label className="fl">
              <span>More scopes</span>
              <input className="in mono" value={d.scopes} onChange={(e) => set({ scopes: e.target.value })} placeholder="groups" />
              <small>openid, email and profile are always asked for.</small>
            </label>
          </>
        )}
        <label className="fl">
          <span>Email domains</span>
          <input className="in mono" value={d.domains} onChange={(e) => set({ domains: e.target.value })} placeholder="acme.com, acme.co.uk" />
          <small>People with these addresses sign in through this provider. Addresses in them count as verified.</small>
        </label>
        <label className="fl">
          <span>Resource id</span>
          <input className="in mono" value={d.resource_id} onChange={(e) => set({ resource_id: e.target.value })} placeholder="acme (optional)" />
          <small>Your own name for it: the API finds it by this too.</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
