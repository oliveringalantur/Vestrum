import { useEffect, useState } from "react";
import type { Overview } from "./types";

type Result<T> = { desk: Overview; query: string; rows: T[]; error?: string };

export function useLibrarySearch<T>(
  desk: Overview | null,
  query: string,
  search: (q: string) => Promise<T[]>,
) {
  const [result, setResult] = useState<Result<T> | null>(null);
  useEffect(() => {
    if (!desk || !query) {
      setResult(null);
      return;
    }
    let current = true;
    // A large session costs a full body scan. Coalesce keystrokes before posting to the worker.
    const timer = setTimeout(async () => {
      try {
        const rows = await search(query);
        if (current) setResult({ desk, query, rows });
      } catch (error) {
        if (current) setResult({ desk, query, rows: [], error: String(error) });
      }
    }, 160);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [desk, query, search]);
  // Reject already-painted results synchronously when authorization or query changes.
  return query && result?.desk === desk && result?.query === query
    ? result
    : null;
}
