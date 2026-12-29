import fs from "node:fs";
import {TranslatorBacking, LatencyOptimisedTranslator} from "./translator.mjs";
const files = {
  model: {name: "model.faen.intgemm.alphas.bin"},
  lex: {name: "lex.50.50.faen.s2t.bin"},
  vocab: {name: "vocab.faen.spm"}
};
class Offline extends TranslatorBacking {
  async loadModelRegistery() { return [{from:"fa", to:"en", files}]; }
  async fetch(name) {
    return new Uint8Array(fs.readFileSync(new URL(name, import.meta.url))).buffer;
  }
}
globalThis.fetch = () => {throw Error("Offline only")};
try {
  const input = fs.readFileSync(0, "utf8").trim();
  if (!input) throw Error();
  const tr = new LatencyOptimisedTranslator({}, new Offline({}));
  try {
    const lines = [];
    for (const line of input.split(/\r?\n/)) {
      if (!/\p{Script=Arabic}/u.test(line)) {lines.push(line); continue;}
      const {target} = await tr.translate({from:"fa",to:"en",text:line,html:false});
      if (!target.text.trim()) throw Error();
      lines.push(target.text.trim());
    }
    fs.writeFileSync(1, lines.join("\n"));
  } finally {tr.delete();}
} catch {process.exit(1);}
