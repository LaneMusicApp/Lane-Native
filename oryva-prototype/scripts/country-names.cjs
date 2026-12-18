// Regenerate the offline equivalent of Electron's Intl.DisplayNames.
const fs = require("node:fs");
const path = require("node:path");
const ui = path.join(__dirname, "../oryva-ui");
const header = fs.readFileSync(path.join(ui, "assets/interface.tsv"), "utf8").split("\n")[0];
const names = header.split("\t").map(code => new Intl.DisplayNames(code, { type: "region" }));
const home = fs.readFileSync(path.join(ui, "src/home.rs"), "utf8");
const codes = Array.from(home.matchAll(/["|]([A-Z]{2}):/g), m => m[1]).sort();
const rows = codes.map(code => [code, ...names.map(locale => locale.of(code))].join("\t"));
fs.writeFileSync(path.join(ui, "assets/country-names.tsv"), rows.join("\n") + "\n");
