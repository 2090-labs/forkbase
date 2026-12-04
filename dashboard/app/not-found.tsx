"use client";

import "./admin.css";
import Link from "next/link";
import { useEffect, useState } from "react";

export default function NotFound() {
  const [path, setPath] = useState("");
  useEffect(() => {
    setPath(window.location.pathname + window.location.search);
    document.title = "No such page · Forkbase";
  }, []);
  return (
    <main className="signin">
      <div className="box">
        <div>
          <h1>No such page</h1>
          <p>This page isn&apos;t part of the dashboard. It may have moved, or the link has a typo.</p>
        </div>
        {path && <code className="ad-nf-path" aria-label="The address you asked for">{path}</code>}
        <div className="ad-nf-links">
          <Link className="btn btn-primary" href="/">Back to the project</Link>
          <Link className="btn" href="/api/">API docs</Link>
          <Link className="btn" href="/settings/">Settings</Link>
        </div>
      </div>
    </main>
  );
}
