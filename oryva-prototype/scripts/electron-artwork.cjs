// Optional, offline migration. Requires classic-level. Only a temporary copy is
// opened with LevelDB. No session, provider grant or other storage value is read.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { ClassicLevel } = require("classic-level");
const keys = ["oryva_playlist_covers_v1", "oryva_imported_playlists_v1", "liner:playlist-covers-v2"];

function project(key, value) {
  const rows = Object.create(null);
  for (const [id, item] of Object.entries(value)) {
    if (!item || !id) continue;
    if (key === keys[0] && typeof item === "string") rows[id] = item;
    if (key === keys[1]) {
      const source = ["spotify", "yandex", "youtube", "soundcloud"].includes(item.source) ? item.source : undefined;
      const coverUrl = typeof item.coverUrl === "string" ? item.coverUrl : undefined;
      if (source || coverUrl) rows[id] = { source, coverUrl };
    }
    if (key === keys[2] && Array.isArray(item.coverUrls) && typeof item.updatedAt === "string") {
      const trackCount = Number.isSafeInteger(item.trackCount) && item.trackCount >= 0 && item.trackCount <= 2147483647
        ? item.trackCount : undefined;
      rows[id] = { updatedAt: item.updatedAt, trackCount, coverUrls: item.coverUrls.filter(x => typeof x === "string").slice(0, 4) };
    }
  }
  return rows;
}

async function main() {
  const [source, origin, owner, output] = process.argv.slice(2);
  if (!source || (origin && (!owner || !output || !owner.includes(":")))) {
    throw Error("Expected: leveldb-directory [origin backend:user-id new-output-file]");
  }
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "oryva-art-"));
  const copy = path.join(temp, "snapshot");
  const groups = new Map();
  try {
    fs.mkdirSync(copy, { mode: 0o700 });
    for (const file of fs.readdirSync(source, { withFileTypes: true })) {
      if (file.isFile() && /^(CURRENT|MANIFEST-\d+|\d+\.(ldb|sst|log))$/.test(file.name)) {
        fs.copyFileSync(path.join(source, file.name), path.join(copy, file.name));
      }
    }
    const db = new ClassicLevel(copy, { createIfMissing: false, keyEncoding: "buffer", valueEncoding: "buffer" });
    await db.open();
    try {
      for await (const rawKey of db.keys()) {
        const [prefix, key] = rawKey.toString().split("\0\x01");
        if (!prefix.startsWith("_") || !keys.includes(key)) continue;
        const site = prefix.slice(1);
        if (origin && origin !== site) continue;
        const raw = await db.get(rawKey);
        if (!raw || raw.length > 16 * 1024 * 1024 || raw[0] > 1) continue;
        const value = JSON.parse(raw.subarray(1).toString(raw[0] ? "latin1" : "utf16le"));
        if (!groups.has(site)) groups.set(site, {});
        groups.get(site)[key] = project(key, value);
      }
    } finally { await db.close(); }
  } finally { fs.rmSync(temp, { recursive: true, force: true }); }

  if (!origin) {
    for (const [site, data] of groups) {
      console.log(JSON.stringify({ origin: site, counts: keys.map(key => Object.keys(data[key] || {}).length) }));
    }
    return;
  }
  if (!groups.has(origin)) throw Error("No entries for selected origin");
  const json = JSON.stringify({ owner, ...groups.get(origin) });
  if (Buffer.byteLength(json) > 16 * 1024 * 1024) throw Error("Artwork file too large");
  fs.writeFileSync(output, json, { flag: "wx", mode: 0o600 });
}
main().catch(e => { console.error("Artwork export failed:", e.code || e.name); process.exitCode = 1; });
