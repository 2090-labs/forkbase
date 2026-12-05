//! Every end-to-end test in one binary: the test files are modules here, so the server and its dependencies are
//! linked once instead of once per file (each link is most of a release build's time and memory).

mod common;

mod actas;
mod agents;
mod auth;
mod builder;
mod chat;
mod claims;
mod daily;
mod declared;
mod e2e;
mod evalruns;
mod functions;
mod gateway;
mod jobs;
mod llm;
mod mcp;
mod migrations;
mod ops;
mod ops_more;
mod observe;
mod projects;
mod rest;
mod rest_embeds;
mod rpc;
mod slack;
mod storage;
mod studio;
mod tools;
mod trials;
mod vectors;
