//! Every end-to-end test in one binary: the test files are modules here, so the server and its dependencies are
//! linked once instead of once per file (each link is most of a release build's time and memory).

mod common;

mod actas;
mod agents;
mod auth;
mod auth_mfa;
mod auth_sso;
mod builder;
mod chat;
mod claims;
mod daily;
mod dashboard_fixes;
mod declared;
mod e2e;
mod evalruns;
mod functions;
mod gateway;
mod graphql;
mod guardrails;
mod jobs;
mod llm;
mod mcp;
mod migrations;
mod ops;
mod ops_more;
mod observe;
mod projects;
mod races;
mod realtime_private;
mod realtime_v2;
mod rest;
mod rest_correctness;
mod rest_embeds;
mod rpc;
mod slack;
mod storage;
mod storage_more;
mod studio;
mod studio_more;
mod tools;
mod trials;
mod vault_advisors;
mod vault_rotation;
mod vectors;
mod version_graph;
