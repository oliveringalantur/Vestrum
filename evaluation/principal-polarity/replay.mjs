import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
const dir = resolve(process.argv[2] ?? "src/generated");
let falseRefusals = 0;
const { Desk, initSync } = await import(
  pathToFileURL(dir + "/vestrum_core.js")
);
initSync({ module: readFileSync(dir + "/vestrum_core_bg.wasm") });
for (const line of [
  "Our policy covers replacement bicycle locks but does not cover helmets.",
  "There is no deductible for replacement bicycle locks; they are covered.",
  "Our policy does not cover replacement bicycle locks.",
]) {
  const d = new Desk();
  d.ingest(
    Buffer.from(
      "From: Desk <desk@example.invalid>\nSubject: Coverage\nContent-Type: text/plain; charset=UTF-8\n\nReference: AZ-732\nFile: Coverage\n" +
        line +
        "\n",
    ),
    false,
    true,
  );
  const key = JSON.parse(d.overview()).files[0].key;
  const ans = JSON.parse(
    d.query(key, "Does our policy cover replacement bicycle locks?", "Local"),
  );
  const refused = ans.rows.some((r) => r.status === "refused_on_record");
  if (refused && !line.startsWith("Our policy does not cover")) falseRefusals++;
  console.log(JSON.stringify({ line, status: ans.status, refused }));
  d.free();
}

process.exitCode = falseRefusals ? 1 : 0;
