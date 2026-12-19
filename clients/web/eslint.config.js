// Lint configuration. The Rust side gates on `clippy -D warnings`; this is the equivalent for
// the client, so CI fails on a warning rather than collecting them.
import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist", "node_modules", "coverage"] },
  js.configs.recommended,
  // Type-aware rules: the point of choosing TypeScript was the type information, and the
  // non-type-aware preset leaves most of it unused.
  ...tseslint.configs.recommendedTypeChecked,
  {
    languageOptions: {
      parserOptions: {
        // `allowDefaultProject` covers the config files themselves, which sit outside
        // tsconfig's `include` but should still be linted.
        projectService: {
          allowDefaultProject: ["eslint.config.js", "vite.config.ts"],
        },
        tsconfigRootDir: import.meta.dirname,
      },
    },
    plugins: { "react-hooks": reactHooks },
    rules: {
      ...reactHooks.configs.recommended.rules,
      // A floating promise in this client means a write that was never awaited — exactly the
      // class of bug the outbox exists to prevent.
      "@typescript-eslint/no-floating-promises": "error",
      "@typescript-eslint/no-misused-promises": "error",
      "@typescript-eslint/consistent-type-imports": "error",
    },
  },
  {
    // Tests reach into the database directly and assert on shapes the app treats as opaque.
    files: ["**/*.test.ts", "**/*.test.tsx"],
    rules: {
      "@typescript-eslint/no-unsafe-assignment": "off",
      "@typescript-eslint/no-non-null-assertion": "off",
      // The test doubles implement async interfaces (`SendFn`, `ConnectionHooks.sleep`), so
      // they are correctly `async` even where their bodies have nothing to await.
      "@typescript-eslint/require-await": "off",
    },
  },
);
