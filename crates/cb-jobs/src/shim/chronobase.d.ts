export class Suspend extends Error {
  until: number;
}
export function step<T>(name: string, fn: () => T | Promise<T>): Promise<T>;
export function sleep(name: string, seconds: number): Promise<void>;
export function sql(query: string, params?: unknown[]): Promise<any>;
export interface Context<P = any> {
  payload: P;
  job: { id: string; attempt: number; function: string };
  run: { id: string; database_url: string; token: string } | null;
  url: string;
  step: typeof step;
  sleep: typeof sleep;
  sql: typeof sql;
}
export function context(): Context;
