// supabase-js's own MFA enroll against a Forkbase: the QR code it hands the app is one SVG data URL.
//
//   node enroll.mjs <url> <anon key> <email> <password>
//
// GoTrue answers `totp.qr_code` as the raw SVG; supabase-js prepends `data:image/svg+xml;utf-8,`. So a server that
// sent a data URL itself would come out prefixed twice. Prints the enroll result's `totp` as JSON.
import { createClient } from "@supabase/supabase-js";

const [url, anon, email, password] = process.argv.slice(2);
const supabase = createClient(url, anon, { auth: { persistSession: false, autoRefreshToken: false } });

const fail = (what) => {
  console.error(`failed: ${what}`);
  process.exit(1);
};

const { error: signInError } = await supabase.auth.signInWithPassword({ email, password });
if (signInError) fail(`sign in: ${signInError.message}`);

const { data, error } = await supabase.auth.mfa.enroll({ factorType: "totp", friendlyName: "supabase-js" });
if (error) fail(`enroll: ${error.message}`);
console.log(JSON.stringify(data.totp));
