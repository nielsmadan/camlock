import { defineConfig } from 'tsdown';

export default defineConfig({
  entry: ['src/index.ts', 'src/errors.ts'],
  unbundle: true,
  format: 'esm',
  platform: 'neutral',
  dts: true,
  outDir: 'dist',
  fixedExtension: false,
  clean: true,
  tsconfig: 'tsconfig.build.json',
});
