#!/usr/bin/env python3
"""Regenerate the novelty-language columns from the shared Electron JSONs."""
import argparse
import json
import re
from collections import defaultdict
from pathlib import Path

CODE = "ru-x-flip"
LABEL = "Пęр'ьęвęр'ьŧышскnи"
NATIVE_ONLY = {
    ("Audio cache", "Аудиокэш"): "audio_cache",
    ("Open folder", "Открыть папку"): "open_folder",
    ("Open", "Открыть"): "open",
    ("Sign in to use the account audio cache.", "Войдите, чтобы использовать аудиокэш."): "audio_cache_sign_in",
}


def flatten(obj, prefix=""):
    result = {}
    for key, value in obj.items():
        name = f"{prefix}{key}"
        if isinstance(value, dict):
            result.update(flatten(value, name + "."))
        elif isinstance(value, str):
            result[name] = value
        else:
            raise ValueError(f"{name}: expected string or object")
    return result


def placeholders(text):
    return sorted(re.findall(r"\{[^{}]+\}", text))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("locales", type=Path, help="Electron src/languages/locales directory")
    parser.add_argument("--assets", type=Path, default=Path(__file__).resolve().parents[1] / "oryva-ui/assets")
    args = parser.parse_args()
    en, ru, flip = (flatten(json.loads((args.locales / f"{code}.json").read_text(encoding="utf-8")))
                    for code in ("en", "ru", CODE))
    if missing := ru.keys() - flip.keys():
        raise ValueError(f"Missing translations: {sorted(missing)}")
    pairs = defaultdict(list)
    for key, english in en.items():
        if key in ru:
            pairs[(english, ru[key])].append(key)
    interface = args.assets / "interface.tsv"
    rows = [line.split("\t") for line in interface.read_text(encoding="utf-8").splitlines()]
    codes = rows[0]
    ru_index = codes.index("ru")
    if CODE in codes:
        index = codes.index(CODE)
        for row in rows:
            row.pop(index)
        ru_index = codes.index("ru")
    for row in rows[2:]:
        pair = (row[0], row[ru_index])
        if keys := pairs.get(pair):
            values = {flip[key] for key in keys}
        elif pair in NATIVE_ONLY:
            values = {flip["native_only." + NATIVE_ONLY[pair]]}
        else:
            raise ValueError(f"Unmapped Native string: {pair!r}")
        if len(values) != 1:
            raise ValueError(f"Conflicting translations: {pair!r}, {values!r}")
        value = values.pop()
        if not value.strip() or "\t" in value or "\n" in value or placeholders(value) != placeholders(row[0]):
            raise ValueError(f"Invalid translation: {pair!r}")
        row.append(value)
    codes.append(CODE)
    rows[1].append(LABEL)
    counts = args.assets / "song-counts.tsv"
    count_rows = [line.split("\t") for line in counts.read_text(encoding="utf-8").splitlines()
                  if not line.startswith(CODE + "\t")]
    forms = [flip[f"common.{media}_{form}"] for media in ("songs", "tracks")
             for form in ("one", "few", "many", "other")]
    if any(placeholders(value) != ["{count}"] or "\t" in value or "\n" in value for value in forms):
        raise ValueError("Invalid media-count form")
    count_rows.append([CODE, *forms])
    if [row[0] for row in count_rows] != codes or any(len(row) != len(codes) for row in rows):
        raise ValueError("Locale tables have inconsistent layout")
    interface.write_text("\n".join("\t".join(row) for row in rows) + "\n", encoding="utf-8")
    counts.write_text("\n".join("\t".join(row) for row in count_rows) + "\n", encoding="utf-8")
    print(f"Generated {len(rows)-2} interface strings and {len(forms)} plural forms.")


if __name__ == "__main__":
    main()
