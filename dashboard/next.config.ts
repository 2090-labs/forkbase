import type { NextConfig } from "next";

// A static export served by the chronobase binary at /dashboard (see crates/chronobase/build.rs).
const config: NextConfig = {
  output: "export",
  basePath: "/dashboard",
  trailingSlash: true,
  images: { unoptimized: true },
  reactStrictMode: true,
  poweredByHeader: false,
  // `next dev`: the API runs elsewhere (CHRONOBASE_URL, default http://127.0.0.1:8000), set from the sign-in page
};

export default config;
