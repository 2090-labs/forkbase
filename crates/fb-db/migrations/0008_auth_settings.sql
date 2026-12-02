-- Auth settings changed from the dashboard, over the file's (`forkbase.toml`, `FORKBASE_*`): one row a setting,
-- named by its path (`signups`, `email.smtp_host`, `google.client_id`, `templates.magic.subject`). The value is JSON;
-- a secret's (`*.client_secret`, `email.smtp_password`) is sealed with the instance's key first. A setting with no row
-- takes the file's value. Times are Unix seconds.
create table auth.settings (
    name text primary key,
    value text not null,
    updated_at bigint not null
);
