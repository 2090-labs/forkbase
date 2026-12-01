import Link from "next/link";

export default function NotFound() {
  return (
    <main className="signin">
      <div className="box">
        <h1>No such page</h1>
        <p>This page isn&apos;t part of the dashboard.</p>
        <Link className="btn" href="/" style={{ alignSelf: "flex-start" }}>
          Back to the project
        </Link>
      </div>
    </main>
  );
}
