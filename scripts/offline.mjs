// Cache only the build manifest. User mail and derived responses never enter this cache.
import { readdir, readFile, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import path from "node:path";
const root = "dist",
  entries = [];
async function visit(dir) {
  for (const item of await readdir(dir, { withFileTypes: true })) {
    const file = path.join(dir, item.name);
    if (item.isDirectory()) await visit(file);
    else if (file !== path.join(root, "sw.js"))
      entries.push("/" + path.relative(root, file).split(path.sep).join("/"));
  }
}
await visit(root);
entries.sort();
const digest = createHash("sha256");
for (const url of entries)
  digest.update(url).update(await readFile(path.join(root, url)));
const version = "vestrum-shell-" + digest.digest("hex").slice(0, 20);
await writeFile(
  path.join(root, "sw.js"),
  `const version=${JSON.stringify(version)};
const paths=new Set(${JSON.stringify(entries)});
self.addEventListener('install',event=>event.waitUntil((async()=>{
 const cache=await caches.open(version);await cache.addAll([...paths]);await self.skipWaiting();
})()));
self.addEventListener('activate',event=>event.waitUntil((async()=>{
 for(const id of await caches.keys())if(id.startsWith('vestrum-shell-')&&id!==version)await caches.delete(id);
 await self.clients.claim();
})()));
self.addEventListener('fetch',event=>{
 const url=new URL(event.request.url),key=url.pathname==='/'?'/index.html':url.pathname;
 // The app shell is served for the root path with ANY query string (e.g.
 // /?fixture=sample deep links); asset paths keep requiring no query.
 if(event.request.method==='GET'&&url.origin===self.location.origin&&(url.pathname==='/'||!url.search)&&paths.has(key)){
 event.respondWith(caches.open(version).then(async cache=>(await cache.match(key))||fetch(event.request)));
 }
});\n`,
);
console.log("Offline shell:", entries.length, "static assets,", version);
