import type { NextConfig } from "next";

// A static export served by the forkbase binary at /dashboard (see crates/forkbase/build.rs).
const config: NextConfig = {
  output: "export",
  basePath: "/dashboard",
  trailingSlash: true,
  images: { unoptimized: true },
  reactStrictMode: true,
  poweredByHeader: false,
  // `next dev`: the API runs elsewhere (FORKBASE_URL, default http://127.0.0.1:8000), set from the sign-in page
};

export default config;
