import { useEffect, useState } from "react";
import { Archive, HardDrive, LockKeyhole, Upload } from "lucide-react";
import type { Overview } from "./types";
import { call } from "./client";
import { seal, unseal, download } from "./envelope";
import {
  clearPersistedVault,
  isPersistedActive,
  savePersistedEml,
  vaultPersistenceActive,
  vaultStatus,
} from "./vaultPersistence";
export function Vault({
  desk,
  refresh,
  resetContext,
  read,
}: {
  desk: Overview;
  read: (id: string) => void;
  refresh: () => Promise<void>;
  resetContext: () => void;
}) {
  const [pass, setPass] = useState(""),
    [note, setNote] = useState(""),
    [busy, setBusy] = useState(false),
    [clear, setClear] = useState(false),
    [restore, setRestore] = useState<File | null>(null),
    // True when user-imported sources are persisted in the encrypted on-device
    // vault (Android host with vaultStatus().ready and persisted user sources);
    // false in a plain browser, where sources stay in memory only.
    [encrypted, setEncrypted] = useState(false);
  useEffect(() => {
    setEncrypted(isPersistedActive() && vaultStatus()?.ready === true);
  }, [desk]);
  async function run(action: () => Promise<string>) {
    if (busy) return;
    setBusy(true);
    setNote("");
    try {
      setNote(await action());
    } catch (e) {
      setNote(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="vaultGrid">
      <section className="panel">
        <HardDrive />
        <h2>
          {desk.vaultKind === "clinton"
            ? "Clinton email archive"
            : desk.vaultKind === "sample"
              ? "Sample vault"
              : "Session vault"}
        </h2>
        <p>
          {desk.sources.length} sources{" "}
          {encrypted ? "saved encrypted on this device" : "in memory"}.{" "}
          {desk.vaultKind === "clinton"
            ? "The bundled Clinton email archive (public transcriptions) is loaded."
            : desk.vaultKind === "sample"
              ? "The synthetic sample fixture pack is loaded."
              : "Your imported correspondence is in this session vault."}{" "}
          Save an encrypted file to keep your work.
        </p>
        <details className="vaultContents"><summary>Browse {desk.sources.length} originals</summary>{desk.sources.map(s => <button key={s.id} onClick={() => read(s.id)}>{s.subject}</button>)}</details>
        <div className="actions">
          <button
            disabled={busy}
            onClick={() => {
              if (!clear) {
                setClear(true);
                return;
              }
              void run(async () => {
                await call("clear");
                // Wipe the encrypted on-device vault too (Android only; a
                // no-op in a plain browser) so vault.db and the vault-scoped
                // chat history are both gone.
                clearPersistedVault();
                resetContext();
                await refresh();
                setClear(false);
                return "Session cleared.";
              });
            }}
          >
            {clear ? "Confirm clear session" : "Clear session"}
          </button>
          <button
            disabled={busy}
            onClick={() =>
              run(async () => {
                await call("sample");
                await refresh();
                return "Clinton email archive loaded.";
              })
            }
          >
            Load Clinton archive
          </button>
        </div>
      </section>
      <section className="panel">
        <Upload />
        <h2>Import correspondence</h2>
        <p>
          Open an EML message or mbox archive. Imported mail waits for review in
          Knowledge before it can support an answer.
        </p>
        <label className="fileButton">
          Choose mail file
          <input
            disabled={busy}
            type="file"
            accept=".eml,.mbox"
            aria-label="Import mail"
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = "";
              if (f)
                void run(async () => {
                  if (f.size > 8 * 1024 * 1024)
                    throw Error("Import limit is 8 MiB.");
                  const before = new Set(desk.sources.map((s) => s.id));
                  const n = await call(
                    "ingest",
                    new Uint8Array(await f.arrayBuffer()),
                    f.name.toLowerCase().endsWith(".mbox"),
                  );
                  await refresh();
                  // Mirror each newly imported user message into the
                  // encrypted on-device vault (Android only; skip extra
                  // worker round-trips completely in a plain browser).
                  if (vaultPersistenceActive()) {
                    const after = await call("overview");
                    for (const s of after.sources) {
                      if (!before.has(s.id)) {
                        try {
                          savePersistedEml(s.id, (await call("read", s.id)).eml, false);
                        } catch {
                          // Best-effort persistence mirror.
                        }
                      }
                    }
                  }
                  return n + " new source(s) imported.";
                });
            }}
          />
        </label>
      </section>
      <section className="panel">
        <LockKeyhole />
        <h2>Encrypted archive</h2>
        <p>
          A passphrase protects the original messages and your review choices.
          Store it separately. Loss of the passphrase means loss of access.
        </p>
        <label>
          Vault passphrase
          <input
            type="password"
            autoComplete="off"
            value={pass}
            onChange={(e) => setPass(e.target.value)}
          />
        </label>
        <div className="actions">
          <button
            disabled={busy || pass.length < 12}
            onClick={() =>
              run(async () => {
                download(
                  await seal(await call("archive"), pass),
                  "vestrum.vault",
                );
                setPass("");
                return "Encrypted archive prepared.";
              })
            }
          >
            Save encrypted file
          </button>
          <label className="fileButton">
            Open vault file
            <input
              type="file"
              accept=".vault"
              aria-label="Open encrypted vault"
              disabled={busy}
              onChange={(e) => {
                setRestore(e.target.files?.[0] ?? null);
                e.target.value = "";
              }}
            />
          </label>
        </div>
        <small>Use at least 12 characters for a new file.</small>
        {restore && (
          <div className="restore">
            <p>Replace this session with {restore.name}?</p>
            <button
              disabled={!pass || busy}
              onClick={() =>
                run(async () => {
                  await call("restore", await unseal(restore, pass));
                  resetContext();
                  await refresh();
                  setRestore(null);
                  setPass("");
                  return "Vault opened.";
                })
              }
            >
              Unlock and replace
            </button>{" "}
            <button onClick={() => setRestore(null)}>Cancel</button>
          </div>
        )}
      </section>
      <section className="panel">
        <Archive />
        <h2>Processing boundary</h2>
        <p>
          Local rules read the first plain-text body on this device. Original
          bytes remain available. No account is connected and no remote
          inference destination is configured.
        </p>
        <small>Engine · Rust / WebAssembly</small>
      </section>
      <p role="status" className="vaultStatus">
        {busy ? "Working locally…" : note}
      </p>
    </div>
  );
}
