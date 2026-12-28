// Makes what `cf deploy --prebuilt` takes, Cloudflare's Build Output, from `cloudflare.config.ts`. `kea` has the result
// in it, so a login needs no build. `worker.js` goes in as it is.
import { cleanBuildOutputDir, writeRootConfig, writeWorkerConfig } from "@cloudflare/build-output-utils";
import { loadAndParseConfig } from "@cloudflare/config";

const root = import.meta.dirname;
const buildContext = { isPreview: false, mode: undefined };
const { config } = await loadAndParseConfig(`${root}/cloudflare.config.ts`, buildContext);
if (!config.worker) throw new Error("cloudflare.config.ts has no Worker");

await cleanBuildOutputDir(root);
await writeRootConfig({ root, buildContext });
await writeWorkerConfig({
  root,
  config: config.worker,
  manifest: { type: "complete", mainModule: "worker.js", modules: { "worker.js": { type: "esm" } } },
});
