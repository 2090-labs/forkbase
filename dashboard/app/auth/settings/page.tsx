"use client";

import { Branded, Logo } from "@/components/logos";
import "../../platform-a.css";
import { useEffect, useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Copy, Failed, Pill, Select, Tabs, Toggle, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health } from "@/components/console";
import { api, AuthSettings, Setting, onCloud } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";

type Tab = "methods" | "urls" | "providers" | "phone" | "email" | "templates" | "security" | "hooks";
type Draft = Record<string, any>;
const TITLES: Record<Tab, [string, string]> = {
  methods: ["Sign-in methods", "How people sign up and sign in to your app."],
  urls: ["URLs", "Where emailed links and social sign-ins may send people back to, and which sites may call the auth API."],
  providers: ["Third-party sign-in", "Sign-in with an account people already have, at Google, GitHub, Apple and others. Each needs an OAuth app made at the provider."],
  phone: ["Phone", "Sign-in with a code sent by text message, or a phone number and a password."],
  email: ["Email", "How sign-in emails go out: verification, sign-in links and codes, password resets, invitations."],
  templates: ["Email templates", "The words of each sign-in email. The link and the six-digit code are added for you."],
  security: ["Security", "Anonymous sign-ins, a second factor from an authenticator app, and a captcha against bots."],
  hooks: ["Hooks", "Endpoints of yours called during sign-in, signed with their secret the Standard Webhooks way."],
};
const HOOKS = [
  { id: "custom_access_token", label: "Custom access token", desc: "Called before each access token is signed, with its claims. It answers the claims to sign: add your own." },
  { id: "send_email", label: "Send email", desc: "Called instead of sending each sign-in email, with the user, the link and the code. Your endpoint sends it." },
  { id: "send_sms", label: "Send SMS", desc: "Called instead of texting each sign-in code, with the user and the code. Your endpoint sends it." },
  { id: "before_user_created", label: "Before user created", desc: "Called before an account is made. Answer an error to refuse it." },
] as const;
const KINDS = [
  { id: "verify", label: "Verify address" },
  { id: "magic", label: "Sign-in link" },
  { id: "reset", label: "Password reset" },
  { id: "invite", label: "Invitation" },
] as const;

export default function AuthSettingsPage() {
  const [q] = useQuery();
  const tab = ((q.get("tab") as Tab) || "methods") as Tab;
  const res = useApi<AuthSettings>("/auth/v1/admin/settings");
  const [draft, setDraft] = useState<Draft>({});
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const data = res.data;
  const changes = Object.keys(draft).length;
  // leaving with unsaved changes asks first
  useEffect(() => {
    if (!changes) return;
    const f = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", f);
    return () => window.removeEventListener("beforeunload", f);
  }, [changes]);

  const st = (name: string): Setting => data?.settings[name] ?? { set: false };
  const value = (name: string) => (name in draft ? (draft[name] === null ? st(name).file : draft[name]) : st(name).value);
  const set = (name: string, v: any) =>
    setDraft((d) => {
      const n = { ...d };
      // undefined: no change after all (a secret's field cleared again)
      if (v === undefined) delete n[name];
      else n[name] = v;
      return n;
    });
  const save = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api("/auth/v1/admin/settings", { method: "PATCH", body: draft });
      setDraft({});
      await res.reload();
      toast.ok("Saved: in force now");
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const discard = async () => {
    if (await confirm({ title: "Discard your changes?", body: `${changes} unsaved ${changes === 1 ? "change" : "changes"} on this page.`, ok: "Discard", danger: true })) setDraft({});
  };
  const p = { st, value, set, draft };

  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />}>
      <ConsoleHead
        title={TITLES[tab]?.[0] ?? "Auth settings"}
        info={TITLES[tab]?.[1]}
        facts={
          data ? (
            <>
              <Fact label="Sign-ups" tone={value("signups") ? undefined : "warn"}>{value("signups") ? "open" : "closed"}</Fact>
              <Health ok={data.email_on} label="Email" detail={String(value("email.mode") ?? "")} />
              <Health ok={data.google_on ? true : null} label="Google" logo={<Logo brand="google" size={13} />} />
              <Health ok={data.github_on ? true : null} label="GitHub" logo={<Logo brand="github" size={13} />} />
              <Fact label="Sessions">{Number(value("session_ttl_s") ?? 0) > 0 ? ttlLabel(Number(value("session_ttl_s"))) : "never expire"}</Fact>
              {changes > 0 && <Fact label="Unsaved" tone="warn">{changes}</Fact>}
            </>
          ) : undefined
        }
      />
      <Failed error={res.error} what="the auth settings" />
      {err && <Callout tone="bad" title="Not saved">{err}</Callout>}
      {!data ? (
        !res.error && (
          <div className="card" aria-busy="true"><div className="ov-card-b"><div className="ov-skel" style={{ height: 220 }} /></div></div>
        )
      ) : (
        <div className="pa-sections">
          {tab === "methods" && <Methods {...p} data={data} />}
          {tab === "urls" && <Urls {...p} data={data} />}
          {tab === "providers" && <Providers {...p} data={data} />}
          {tab === "phone" && <Phone {...p} data={data} />}
          {tab === "email" && <Email {...p} data={data} dirty={changes > 0} />}
          {tab === "templates" && <Templates {...p} />}
          {tab === "security" && <Security {...p} data={data} />}
          {tab === "hooks" && <Hooks {...p} data={data} />}
          <div className={`card pa-savebar${changes ? " dirty" : ""}`} role="region" aria-label="Save changes">
            <span className="muted">
              {changes ? `${changes} unsaved ${changes === 1 ? "change" : "changes"}` : onCloud() ? "Changes take effect as soon as you save." : "Settings set here win over forkbase.toml, and take effect without a restart."}
            </span>
            <span className="sp" />
            {changes > 0 && <Btn onClick={discard}>Discard</Btn>}
            <Btn kind="primary" disabled={!changes || busy} onClick={save}>{busy ? "Saving…" : "Save"}</Btn>
          </div>
        </div>
      )}
    </Frame>
  );
}

type P = { st: (n: string) => Setting; value: (n: string) => any; set: (n: string, v: any) => void; draft: Draft };

/** Where a setting's value comes from, and a way back to the file's. */
function Source({ name, st, set, draft }: P & { name: string }) {
  const s = st(name);
  const pending = name in draft;
  const resetting = pending && draft[name] === null;
  if (resetting) return <div className="set-src">{onCloud() ? "Goes back to the default when saved" : "Goes back to forkbase.toml's value when saved"}</div>;
  if (pending) return <div className="set-src">Changed, not saved yet</div>;
  if (!s.set) return <div className="set-src">{onCloud() ? "Default" : "From forkbase.toml"}</div>;
  return (
    <div className="set-src">
      Set here · <button type="button" onClick={() => set(name, null)}>{onCloud() ? "use the default" : "use forkbase.toml's"}{s.secret ? "" : s.file !== undefined && s.file !== "" && !Array.isArray(s.file) ? ` (${String(s.file)})` : ""}</button>
    </div>
  );
}

const unit = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
const ttlLabel = (s: number) =>
  s <= 0 ? "Never" : s < 3600 ? unit(Math.round(s / 60), "minute") : s < 86400 ? unit(Math.round(s / 3600), "hour") : s % 31536000 === 0 ? unit(s / 31536000, "year") : s % 604800 === 0 && s < 2592000 ? unit(s / 604800, "week") : unit(Math.round(s / 86400), "day");

// A lifetime picked from `choices` (seconds; 0 is never), keeping a value set elsewhere that isn't one of them.
function Ttl(p: P & { name: string; title: string; desc: React.ReactNode; choices: number[] }) {
  const v = Number(p.value(p.name) ?? 0);
  return (
    <Row title={p.title} desc={p.desc}>
      <div style={{ width: 240 }}>
        <Select
          label={p.title}
          value={String(v)}
          onChange={(x) => p.set(p.name, Number(x))}
          options={[...p.choices, ...(p.choices.includes(v) ? [] : [v])].sort((a, b) => a - b).map((s) => ({ value: String(s), label: ttlLabel(s) }))}
        />
      </div>
      <Source {...p} />
    </Row>
  );
}

function Row({ title, desc, children }: { title: string; desc?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="set-row pa-row">
      <div>
        <b>{title}</b>
        {desc && <p>{desc}</p>}
      </div>
      <div className="pa-ctl">{children}</div>
    </div>
  );
}

function Bool(p: P & { name: string; label: string; title: string; desc?: React.ReactNode }) {
  return (
    <Row title={p.title} desc={p.desc}>
      <Toggle checked={!!p.value(p.name)} onChange={(v) => p.set(p.name, v)}>{p.label}</Toggle>
      <Source {...p} />
    </Row>
  );
}

function Text(p: P & { name: string; title: string; desc?: React.ReactNode; placeholder?: string; mono?: boolean; area?: boolean }) {
  const v = p.value(p.name) ?? "";
  return (
    <Row title={p.title} desc={p.desc}>
      {p.area ? (
        <textarea className="in" rows={3} aria-label={p.title} value={v} onChange={(e) => p.set(p.name, e.target.value)} placeholder={p.placeholder} />
      ) : (
        <input className={`in${p.mono ? " mono" : ""}`} aria-label={p.title} value={v} onChange={(e) => p.set(p.name, e.target.value)} placeholder={p.placeholder} />
      )}
      <Source {...p} />
    </Row>
  );
}

function Secret(p: P & { name: string; title: string; desc?: React.ReactNode }) {
  const s = p.st(p.name);
  const pending = p.name in p.draft && p.draft[p.name] !== null;
  return (
    <Row title={p.title} desc={p.desc}>
      <input
        className="in mono"
        type="password"
        autoComplete="new-password"
        aria-label={p.title}
        value={pending ? p.draft[p.name] : ""}
        onChange={(e) => p.set(p.name, e.target.value || undefined)}
        placeholder={s.has ? "saved · type to replace" : "not set"}
      />
      <div className="gap2" style={{ gap: 6 }}>
        {s.has ? <Pill tone="ok-p">saved</Pill> : <Pill>empty</Pill>}
        <Source {...p} />
      </div>
    </Row>
  );
}

/** A list of URLs, one a line. */
function List(p: P & { name: string; title: string; desc?: React.ReactNode; placeholder: string }) {
  const list: string[] = p.value(p.name) ?? [];
  const put = (l: string[]) => p.set(p.name, l);
  return (
    <Row title={p.title} desc={p.desc}>
      <div className="list-in">
        {list.map((u, i) => (
          <div className="row" key={i}>
            <input className="in mono" aria-label={`${p.title} ${i + 1}`} value={u} onChange={(e) => put(list.map((x, j) => (j === i ? e.target.value : x)))} placeholder={p.placeholder} />
            <Btn kind="ghost" iconOnly icon="trash" aria-label={`Remove ${u || "this URL"}`} onClick={() => put(list.filter((_, j) => j !== i))} />
          </div>
        ))}
        <div><Btn small icon="plus" onClick={() => put([...list, ""])}>Add</Btn></div>
      </div>
      <Source {...p} />
    </Row>
  );
}

function Methods(p: P & { data: AuthSettings }) {
  const noMail = !p.data.email_on;
  return (
    <>
      <Card title="Sign-in" flush>
        <Bool {...p} name="signups" title="Sign-ups" label="New people may sign up" desc="Off: only people you make or invite under Users can sign in." />
        <Bool {...p} name="passwords" title="Email and password" label="Sign in with a password" />
        <Bool {...p} name="magic_links" title="Email links and codes" label="Email a sign-in link and a six-digit code" desc={noMail ? "Email is off on this server, so none go out: set it up under Email." : undefined} />
        <Bool {...p} name="require_verified" title="Verified addresses" label="A password sign-in waits until the address is verified" desc={noMail ? "Needs email, which is off." : undefined} />
      </Card>
      <Card title="Sessions" flush>
        <Ttl {...p} name="access_ttl_s" title="Access token lifetime" choices={[300, 900, 1800, 3600, 7200, 21600, 43200, 86400, 604800]}
          desc="How long an access token (the JWT) lives before the app refreshes it. Shorter ends a removed person's access sooner." />
        <Ttl {...p} name="session_ttl_s" title="Session lifetime" choices={[0, 3600, 28800, 86400, 604800, 2592000, 7776000, 31536000]}
          desc="How long people stay signed in after signing in, however often the app refreshes. Never: the refresh token keeps working until they sign out." />
        <Ttl {...p} name="inactivity_ttl_s" title="Inactivity timeout" choices={[0, 3600, 86400, 604800, 1209600, 2592000, 7776000]}
          desc="Signs people out when their app hasn't refreshed the session for this long. Keep it longer than the access token lifetime." />
      </Card>
    </>
  );
}

function Urls(p: P & { data: AuthSettings }) {
  return (
    <>
      <Card title="Where people return" flush>
        <Text {...p} name="site_url" title="Site URL" mono placeholder="https://app.example.com" desc="Your app's address: where people land after an emailed link when the app names no other. Always allowed." />
        <List {...p} name="redirect_urls" title="Redirect URLs" placeholder="https://app.example.com/welcome" desc="Other places redirect_to may send people. A URL allows itself and the paths under it." />
      </Card>
      <Card title="Browser access" flush>
        <List {...p} name="origins" title="Allowed origins" placeholder="https://admin.example.com" desc="Sites whose pages may call /auth/v1 from the browser (CORS). The site URL's and redirect URLs' origins are in already." />
      </Card>
      <Card title={onCloud() ? "This project" : "This server"} flush>
        <Row title="Issuer URL" desc={onCloud() ? "Tokens name it as their issuer and emailed links point at it. It stays the same for as long as the project exists." : "Tokens name it as their issuer and emailed links point at it. Set in forkbase.toml (auth.external_url), since changing it signs everyone out."}>
          <div className="gap2"><code className="inline">{p.data.external_url}</code><Copy text={p.data.external_url} label="Copy the server's URL" /></div>
        </Row>
      </Card>
    </>
  );
}

/** The providers beside Google and GitHub, as the server names them, with what each needs beside an id and secret. */
const MORE: { id: string; name: string; where: string; url?: string; apple?: boolean }[] = [
  { id: "apple", name: "Apple", where: "Apple Developer, Certificates, Identifiers and Profiles: a Services ID with Sign in with Apple, and this as a return URL.", apple: true },
  { id: "azure", name: "Microsoft (Azure)", where: "Microsoft Entra admin center, App registrations: a web platform with this redirect URI.", url: "https://login.microsoftonline.com/<tenant>" },
  { id: "gitlab", name: "GitLab", where: "GitLab, Preferences, Applications: this as the redirect URI, scope read_user.", url: "https://gitlab.com" },
  { id: "bitbucket", name: "Bitbucket", where: "Bitbucket workspace settings, OAuth consumers: this as the callback URL." },
  { id: "discord", name: "Discord", where: "Discord Developer Portal, OAuth2: add this redirect." },
  { id: "facebook", name: "Facebook", where: "Meta for Developers, Facebook Login settings: a valid OAuth redirect URI." },
  { id: "twitter", name: "X (Twitter)", where: "X Developer Portal, User authentication settings (OAuth 2.0): this as the callback URI." },
  { id: "slack", name: "Slack", where: "Slack API, your app, OAuth and Permissions: add this redirect URL." },
  { id: "spotify", name: "Spotify", where: "Spotify for Developers dashboard, your app's settings: a redirect URI." },
  { id: "twitch", name: "Twitch", where: "Twitch Developer Console, your application: an OAuth redirect URL." },
  { id: "linkedin", name: "LinkedIn", where: "LinkedIn Developers, your app, Auth: an authorized redirect URL (Sign In with LinkedIn using OpenID Connect)." },
  { id: "notion", name: "Notion", where: "Notion integrations: a public integration with this redirect URI." },
  { id: "zoom", name: "Zoom", where: "Zoom App Marketplace, your OAuth app: the redirect URL and allow list." },
  { id: "keycloak", name: "Keycloak", where: "Keycloak admin console, your realm, Clients: a valid redirect URI.", url: "https://kc.example.com/realms/<realm>" },
  { id: "workos", name: "WorkOS", where: "WorkOS dashboard, Redirects: add this redirect URI." },
  { id: "figma", name: "Figma", where: "Figma, your OAuth app: add this callback URL." },
  { id: "kakao", name: "Kakao", where: "Kakao Developers, your app, Kakao Login: a redirect URI." },
];

function Providers(p: P & { data: AuthSettings }) {
  const card = (id: string, name: React.ReactNode, where: React.ReactNode, extra?: React.ReactNode) => {
    const on = !!p.data.providers_on?.[id];
    return (
      <Card key={id} title={name} flush actions={<>{!on && <span className="muted pa-hint">On once it has a client id and a secret</span>}{on ? <Pill tone="ok-p">on</Pill> : <Pill>off</Pill>}</>}>
        <Row title="Callback URL" desc={where}>
          <div className="gap2" style={{ flexWrap: "nowrap" }}><code className="inline ellipsis">{p.data.callbacks[id]}</code><Copy text={p.data.callbacks[id]} label={`Copy the callback URL`} /></div>
        </Row>
        <Text {...p} name={`${id}.client_id`} title="Client id" mono />
        {extra}
        <Secret {...p} name={`${id}.client_secret`} title="Client secret" desc={id === "apple" ? "Or leave it empty and give the key below: a secret is made from it for each sign-in." : undefined} />
      </Card>
    );
  };
  const [pick, setPick] = useState(MORE.find((m) => p.data.providers_on?.[m.id])?.id ?? "apple");
  const m = MORE.find((x) => x.id === pick) ?? MORE[0];
  const on = MORE.filter((x) => p.data.providers_on?.[x.id]);
  return (
    <>
      {card("google", <Branded name="Google" brand="google" size={17} />, <>Google Cloud console, APIs and services, Credentials: an OAuth client of type Web application, with this as an authorized redirect URI.</>)}
      {card("github", <Branded name="GitHub" brand="github" size={17} />, <>GitHub, Settings, Developer settings, OAuth Apps: this is the authorization callback URL.</>)}
      <Card title="More providers" flush actions={on.length ? <span className="muted pa-hint">On: {on.map((x) => x.name).join(", ")}</span> : undefined}>
        <Row title="Provider" desc="Pick one to set it up.">
          <div style={{ maxWidth: 320 }}>
            <Select label="Provider" value={pick} onChange={setPick} options={MORE.map((x) => ({ value: x.id, label: `${x.name}${p.data.providers_on?.[x.id] ? " · on" : ""}` }))} />
          </div>
        </Row>
      </Card>
      {card(
        m.id,
        m.name,
        m.where,
        <>
          {m.url && <Text {...p} name={`${m.id}.url`} title="Address" mono placeholder={m.url} desc="The provider's own address for your account. Empty: the public one." />}
          {m.apple && (
            <>
              <Text {...p} name="apple.team_id" title="Team id" mono placeholder="ABCDE12345" />
              <Text {...p} name="apple.key_id" title="Key id" mono placeholder="KEY1234567" />
              <SecretArea {...p} name="apple.private_key" title="Private key" desc="The .p8 file's text, from Keys in Apple Developer." />
            </>
          )}
          <Text {...p} name={`${m.id}.scopes`} title="Scopes" mono desc="Empty: the provider's usual ones." />
        </>,
      )}
    </>
  );
}

/** A multi-line secret (a private key): never shown back. */
function SecretArea(p: P & { name: string; title: string; desc?: React.ReactNode }) {
  const s = p.st(p.name);
  const pending = p.name in p.draft && p.draft[p.name] !== null;
  return (
    <Row title={p.title} desc={p.desc}>
      <textarea
        className="in mono"
        rows={4}
        autoComplete="off"
        spellCheck={false}
        aria-label={p.title}
        value={pending ? p.draft[p.name] : ""}
        onChange={(e) => p.set(p.name, e.target.value || undefined)}
        placeholder={s.has ? "saved · paste to replace" : "-----BEGIN PRIVATE KEY-----"}
      />
      <div className="gap2" style={{ gap: 6 }}>
        {s.has ? <Pill tone="ok-p">saved</Pill> : <Pill>empty</Pill>}
        <Source {...p} />
      </div>
    </Row>
  );
}

const SMS = [
  { value: "twilio", label: "Twilio" },
  { value: "twilio_verify", label: "Twilio Verify · Twilio makes and checks the codes" },
  { value: "messagebird", label: "MessageBird" },
  { value: "vonage", label: "Vonage" },
  { value: "log", label: "Log · written to the server's log (development)" },
];

function Phone(p: P & { data: AuthSettings }) {
  const provider = p.value("phone.provider") ?? "log";
  return (
    <>
      <Card title="Phone sign-in" flush actions={p.data.phone_on ? <Pill tone="ok-p">on</Pill> : <Pill>off</Pill>}>
        <Bool {...p} name="phone.enabled" title="Phone" label="Sign in with a texted code, or a phone and a password" />
        <Ttl {...p} name="phone.otp_ttl_s" title="Code lifetime" choices={[60, 300, 600, 1800, 3600]} desc="How long a texted code works." />
        <Ttl {...p} name="phone.max_frequency_s" title="Between codes" choices={[0, 30, 60, 120, 300]} desc="The least time between two codes to one number. Five an hour at most either way." />
        <Text {...p} name="phone.template" title="Message" desc="{{ .Code }} is replaced by the code." />
        <Text {...p} name="phone.test_otp" title="Test numbers" mono area placeholder="15550000000=123456" desc="number=code, one a line or comma separated: these numbers get that code and nothing is texted. For app store review and tests." />
      </Card>
      <Card title="Texts" flush actions={p.data.sms_ready ? <Pill tone="warn-p">not ready</Pill> : <Pill tone="ok-p">ready</Pill>}>
        <Row title="Send through" desc={p.data.sms_ready ?? (provider === "log" ? "Codes go to the log only: fine on your machine, not for real people." : undefined)}>
          <div style={{ maxWidth: 360 }}><Select label="SMS provider" value={provider} onChange={(v) => p.set("phone.provider", v)} options={SMS} /></div>
          <Source {...p} name="phone.provider" />
        </Row>
        {(provider === "twilio" || provider === "twilio_verify") && (
          <>
            <Text {...p} name="phone.twilio_account_sid" title="Account SID" mono placeholder="AC..." />
            <Secret {...p} name="phone.twilio_auth_token" title="Auth token" />
            {provider === "twilio" ? (
              <Text {...p} name="phone.twilio_message_service_sid" title="Messaging service SID or number" mono placeholder="MG... or +15550100000" />
            ) : (
              <Text {...p} name="phone.twilio_verify_service_sid" title="Verify service SID" mono placeholder="VA..." />
            )}
          </>
        )}
        {provider === "messagebird" && (
          <>
            <Secret {...p} name="phone.messagebird_access_key" title="Access key" />
            <Text {...p} name="phone.messagebird_originator" title="Originator" mono desc="The sender: a number or a name." />
          </>
        )}
        {provider === "vonage" && (
          <>
            <Text {...p} name="phone.vonage_api_key" title="API key" mono />
            <Secret {...p} name="phone.vonage_api_secret" title="API secret" />
            <Text {...p} name="phone.vonage_from" title="From" mono desc="The sender: a number or a name." />
          </>
        )}
      </Card>
    </>
  );
}

function Email(p: P & { data: AuthSettings; dirty: boolean }) {
  const toast = useToast();
  const mode = p.value("email.mode") ?? "log";
  const [to, setTo] = useState("");
  const [sending, setSending] = useState(false);
  const test = async () => {
    setSending(true);
    try {
      await api("/auth/v1/admin/settings/test-email", { method: "POST", body: { to } });
      toast.ok(mode === "log" ? "Written to the server's log" : `Sent to ${to}`);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setSending(false);
    }
  };
  const modes = [
    { value: "smtp", label: "SMTP · through your mail server" },
    { value: "log", label: "Log · written to the server's log (development)" },
    { value: "off", label: "Off · nothing that needs an email works" },
    ...(mode === "file" ? [{ value: "file", label: "File · appended to a file (tests)" }] : []),
  ];
  return (
    <>
      <Card title="Delivery" flush actions={p.data.email_on ? <Pill tone="ok-p">on</Pill> : <Pill tone="warn-p">off</Pill>}>
        <Row title="Send through" desc={mode === "log" ? "Emails, links included, go to the log only: fine on your machine, not for real people." : undefined}>
          <div style={{ maxWidth: 360 }}><Select label="Delivery" value={mode} onChange={(v) => p.set("email.mode", v)} options={modes} /></div>
          <Source {...p} name="email.mode" />
        </Row>
        {mode === "smtp" && (
          <>
            <Text {...p} name="email.from" title="From" placeholder="Acme <no-reply@acme.com>" desc="The sender people see. Your mail server must be allowed to send as it." />
            <Text {...p} name="email.smtp_host" title="SMTP host" mono placeholder="smtp.postmarkapp.com" />
            <Row title="Port and security">
              <div className="gap2" style={{ flexWrap: "nowrap" }}>
                <input className="in mono" style={{ width: 110 }} inputMode="numeric" aria-label="SMTP port" value={p.value("email.smtp_port") ?? ""} onChange={(e) => p.set("email.smtp_port", Number(e.target.value.replace(/\D/g, "")) || 0)} />
                <div style={{ flex: 1 }}>
                  <Select
                    label="SMTP security"
                    value={p.value("email.smtp_tls") ?? "starttls"}
                    onChange={(v) => p.set("email.smtp_tls", v)}
                    options={[
                      { value: "starttls", label: "STARTTLS · usually port 587" },
                      { value: "tls", label: "TLS · usually port 465" },
                      { value: "none", label: "None · local relays only" },
                    ]}
                  />
                </div>
              </div>
              <Source {...p} name="email.smtp_port" />
            </Row>
            <Text {...p} name="email.smtp_user" title="Username" mono />
            <Secret {...p} name="email.smtp_password" title="Password" />
          </>
        )}
      </Card>
      <Card title="Test" flush>
        <Row title="Send a test" desc={p.dirty ? "Save first: the test uses the settings in force." : "With the settings in force. A failure says what the mail server answered."}>
          <form className="gap2" style={{ flexWrap: "nowrap" }} onSubmit={(e) => { e.preventDefault(); void test(); }}>
            <input className="in" type="email" aria-label="Send a test to" value={to} onChange={(e) => setTo(e.target.value)} placeholder="you@example.com" />
            <Btn type="submit" disabled={!to.includes("@") || sending || p.dirty || mode === "off"}>{sending ? "Sending…" : "Send"}</Btn>
          </form>
        </Row>
      </Card>
    </>
  );
}

function Security(p: P & { data: AuthSettings }) {
  const provider = p.value("captcha.provider") ?? "";
  return (
    <>
      <Card title="Anonymous sign-ins" flush>
        <Bool {...p} name="anonymous_sign_ins" title="Anonymous users" label="Let people sign in without an email"
          desc="signInAnonymously() makes a user with is_anonymous in their token. They add an email later and keep their id. Needs sign-ups on." />
      </Card>
      <Card title="Multi-factor" flush>
        <Bool {...p} name="mfa.totp" title="Authenticator apps" label="People may add an authenticator app"
          desc="A verified code raises the session to aal2. Check (auth.jwt() ->> 'aal') = 'aal2' in policies where it matters." />
        <Row title="Most factors per person" desc="Verified or not, 1 to 50.">
          <input className="in mono" style={{ width: 110 }} inputMode="numeric" aria-label="Most factors per person" value={p.value("mfa.max_factors") ?? ""} onChange={(e) => p.set("mfa.max_factors", Number(e.target.value.replace(/\D/g, "")) || 0)} />
          <Source {...p} name="mfa.max_factors" />
        </Row>
      </Card>
      <Card title="Captcha" flush actions={p.data.captcha_on ? <Pill tone="ok-p">on</Pill> : <Pill>off</Pill>}>
        <Row title="Provider" desc="Checked on sign-up, password sign-in, emailed links and codes, and password recovery. The app sends the widget's token as captchaToken.">
          <div style={{ maxWidth: 360 }}>
            <Select
              label="Captcha provider"
              value={provider}
              onChange={(v) => p.set("captcha.provider", v)}
              options={[
                { value: "", label: "None" },
                { value: "hcaptcha", label: "hCaptcha" },
                { value: "turnstile", label: "Cloudflare Turnstile" },
              ]}
            />
          </div>
          <Source {...p} name="captcha.provider" />
        </Row>
        {provider !== "" && <Secret {...p} name="captcha.secret" title="Secret key" desc="The provider's secret key. Save it with the provider." />}
      </Card>
    </>
  );
}

function Hooks(p: P & { data: AuthSettings }) {
  return (
    <>
      {HOOKS.map((h) => {
        const on = !!p.data.hooks_on?.[h.id];
        return (
          <Card key={h.id} title={h.label} flush actions={on ? <Pill tone="ok-p">on</Pill> : <Pill>off</Pill>}>
            <Text {...p} name={`hooks.${h.id}.url`} title="URL" mono placeholder="https://api.example.com/hooks/auth" desc={h.desc} />
            <Secret {...p} name={`hooks.${h.id}.secret`} title="Secret" desc="v1,whsec_ followed by base64. Signs every call; save it with the URL." />
            <Row title="Time limit" desc="How long to wait for the answer. A hook that doesn't answer in time fails the sign-in step.">
              <input className="in mono" style={{ width: 110 }} inputMode="numeric" aria-label={`${h.label} time limit in milliseconds`} value={p.value(`hooks.${h.id}.timeout_ms`) ?? ""} onChange={(e) => p.set(`hooks.${h.id}.timeout_ms`, Number(e.target.value.replace(/\D/g, "")) || 0)} />
              <span className="muted">ms</span>
              <Source {...p} name={`hooks.${h.id}.timeout_ms`} />
            </Row>
          </Card>
        );
      })}
    </>
  );
}

function Templates(p: P) {
  const [kind, setKind] = useState<(typeof KINDS)[number]["id"]>("magic");
  const f = (part: string) => `templates.${kind}.${part}`;
  const words = useMemo(() => ({ subject: p.value(f("subject")) ?? "", body: p.value(f("body")) ?? "", button: p.value(f("button")) ?? "" }), [p, kind]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <Card title="Template" flush actions={<Tabs small label="Email" value={kind} onChange={setKind} tabs={KINDS.map((k) => ({ id: k.id, label: k.label }))} />}>
      <Text {...p} name={f("subject")} title="Subject" />
      <Text {...p} name={f("body")} title="Text" area desc="Plain text, above the button." />
      <Text {...p} name={f("button")} title="Button" />
      <Row title="Preview" desc={kind === "magic" ? "The six-digit code is added under the button." : "The link goes on the button."}>
        <div className="mail-prev">
          <div className="muted" style={{ fontSize: 13, marginBottom: 8 }}>Subject: <b>{words.subject}</b></div>
          <div style={{ fontWeight: 600, fontSize: 18, marginBottom: 6 }}>{words.subject}</div>
          <p style={{ margin: "0 0 14px", whiteSpace: "pre-wrap" }}>{words.body}</p>
          <span className="mail-btn">{words.button}</span>
          {kind === "magic" && <p style={{ margin: "12px 0 0" }}>Or enter this code: <b>123456</b></p>}
        </div>
      </Row>
    </Card>
  );
}
