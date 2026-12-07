import type { Commands } from "./types";
const worker = new Worker(new URL("./desk.worker.ts", import.meta.url), {
  type: "module",
});
let sequence = 0;
const pending = new Map<
  number,
  { resolve: (value: unknown) => void; reject: (error: Error) => void }
>();
worker.onmessage = ({ data }) => {
  const job = pending.get(data.id);
  if (!job) return;
  pending.delete(data.id);
  if (data.error) job.reject(new Error(data.error));
  else job.resolve(data.value);
};
worker.onerror = () => {
  for (const job of pending.values())
    job.reject(new Error("The local engine could not start."));
  pending.clear();
};
export function call<K extends keyof Commands>(
  op: K,
  ...args: Commands[K][0]
): Promise<Commands[K][1]> {
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
    worker.postMessage({ id, op, args });
  });
}
