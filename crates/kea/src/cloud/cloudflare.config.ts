// Kea's Worker, in the settings of `cf`. After a change: `just worker`.
import { bindings, defineConfig, exports } from "cf/config";

const name = "kea-projects";

export default defineConfig({
  worker: {
    name,
    entrypoint: "./worker.js",
    compatibilityDate: "2026-12-17",
    workersDev: true,
    previewUrls: false,
    env: {
      KEA: bindings.durableObject({ worker: name, exportName: "Kea" }),
      PROJECTS: bindings.artifacts({ namespace: name }),
      // The hash of the secret of the computer that ran `kea cloud login`, which gives it.
      FIRST: bindings.secret(),
    },
    exports: { Kea: exports.durableObject({ storage: "sqlite" }) },
  },
});
