import { defineConfig } from "orval";

export default defineConfig({
  coordApi: {
    input: {
      target: "./openapi.json",
    },
    output: {
      mode: "single",
      target: "./src/generated/api/coord-api.ts",
      client: "fetch",
      clean: true,
      prettier: false,
      override: {
        fetch: {
          includeHttpResponseReturnType: false,
        },
        mutator: {
          path: "./src/lib/api-mutator.ts",
          name: "coordFetch",
        },
      },
    },
  },
});
