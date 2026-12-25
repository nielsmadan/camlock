import { spawnSync } from 'node:child_process';
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { builtinModules } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const PACKAGE = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const ROOT = resolve(PACKAGE, '..');
const CACHE = join(ROOT, '.cache', 'typescript');
const NPM_CACHE = join(ROOT, '.cache', 'npm');
const BIN = join(PACKAGE, 'node_modules', '.bin');
const PROBE = join(PACKAGE, 'scripts', 'package-check');

const PROFILES = [
  { id: 'es2023', emit: true, options: { lib: ['ES2023'], types: [] } },
  { id: 'dom', emit: false, options: { lib: ['ES2023', 'DOM', 'DOM.Iterable'], types: [] } },
  {
    id: 'node',
    emit: false,
    options: {
      lib: ['ES2023'],
      types: ['node'],
      typeRoots: [join(PACKAGE, 'node_modules', '@types')],
    },
  },
];

const PLATFORM_PROBE = `import type { AbortSignalLike, FetchLike } from 'camlock';

export const platformFetch: FetchLike = globalThis.fetch;
export const platformSignal: AbortSignalLike = new AbortController().signal;
`;

function stage(name) {
  console.log(`==> ${name}`);
}

function run(command, args, options = {}) {
  const env = { ...process.env, npm_config_cache: NPM_CACHE, ...options.env };
  delete env.OPENROUTER_API_KEY;
  delete env.AI_GATEWAY_API_KEY;
  delete env.REQUESTY_API_KEY;
  const result = spawnSync(command, args, {
    cwd: options.cwd ?? PACKAGE,
    encoding: 'utf8',
    env,
  });
  if (result.status !== 0) {
    const detail = `${result.stdout ?? ''}${result.stderr ?? ''}`;
    throw new Error(`${command} ${args.join(' ')} exited ${String(result.status)}\n${detail}`);
  }
  return result.stdout;
}

function parseArguments(argv) {
  if (argv.length === 0) return { tarball: null };
  const [flag, value, ...rest] = argv;
  if (flag !== '--tarball' || rest.length > 0) {
    throw new Error(`unrecognised arguments: ${argv.join(' ')} (usage: [--tarball PATH])`);
  }
  if (value === undefined) throw new Error('--tarball needs a path');
  return { tarball: resolve(value) };
}

function obtainTarball(work, requested) {
  if (requested !== null) {
    if (!existsSync(requested)) throw new Error(`tarball not found: ${requested}`);
    const copy = join(work, 'camlock.tgz');
    cpSync(requested, copy);
    return copy;
  }
  stage('build and pack');
  const staging = join(work, 'package');
  mkdirSync(staging);
  run('npm', ['run', 'build', '--', '--out-dir', join(staging, 'dist')]);
  for (const name of ['package.json', 'README.md', 'LICENSE']) {
    cpSync(join(PACKAGE, name), join(staging, name));
  }
  run('npm', ['pack', '--pack-destination', work], { cwd: staging });
  const [name] = readdirSync(work).filter((file) => file.endsWith('.tgz'));
  if (name === undefined) throw new Error('npm pack produced no tarball');
  return join(work, name);
}

function writeProfile(consumer, { id, emit, options }) {
  const directory = join(consumer, `profile-${id}`);
  mkdirSync(directory, { recursive: true });
  const compilerOptions = {
    target: 'ES2023',
    module: 'ESNext',
    moduleResolution: 'Bundler',
    strict: true,
    exactOptionalPropertyTypes: true,
    noUncheckedIndexedAccess: true,
    verbatimModuleSyntax: true,
    skipLibCheck: false,
    ...options,
  };
  if (emit) {
    compilerOptions.outDir = join(consumer, 'out');
    compilerOptions.rootDir = consumer;
  } else {
    compilerOptions.noEmit = true;
  }
  const files = [join(consumer, 'probe.ts')];
  if (!emit) files.push(join(consumer, 'platform.ts'));
  writeFileSync(
    join(directory, 'tsconfig.json'),
    JSON.stringify({ compilerOptions, files }, null, 2),
  );
  return join(directory, 'tsconfig.json');
}

function typeCheckProfiles(consumer) {
  for (const profile of PROFILES) {
    stage(`type-check profile ${profile.id}`);
    run(join(BIN, 'tsc'), ['-p', writeProfile(consumer, profile)], { cwd: consumer });
  }
}

function runtimeProbe(runtime, consumer, args = []) {
  stage(`run probe in ${runtime}`);
  const out = run(runtime, [...args, join(consumer, 'out', 'run.mjs')], {
    cwd: consumer,
    env: { DENO_DIR: join(consumer, 'deno-cache') },
  });
  console.log(out.trim());
}

function bundleBrowser(consumer) {
  stage('bundle and run browser consumer');
  const config = join(consumer, 'tsdown.config.mjs');
  writeFileSync(
    config,
    `export default {
  entry: { browser: './out/browser-probe.mjs' },
  format: 'iife',
  platform: 'browser',
  outDir: './browser-dist',
  dts: false,
  clean: true,
  minify: false,
  deps: { alwaysBundle: [/.*/], onlyBundle: false },
};
`,
  );
  run(join(BIN, 'tsdown'), ['--config', config], { cwd: consumer });
  const dist = join(consumer, 'browser-dist');
  const files = readdirSync(dist).filter((name) => name.endsWith('.js'));
  if (files.length !== 1) {
    throw new Error(`expected exactly one browser bundle file, found ${String(files.length)}`);
  }
  const source = readFileSync(join(dist, files[0]), 'utf8');
  if (/node:/.test(source)) throw new Error('browser bundle contains node: specifiers');
  if (/\b(?:require|import)\s*\(/.test(source)) {
    throw new Error('browser bundle has external imports');
  }
  const builtin = builtinModules.find((name) =>
    new RegExp(`\\bfrom\\s*['"]${name}['"]|\\b(?:require|import)\\s*\\(?\\s*['"]${name}['"]`).test(
      source,
    ),
  );
  if (builtin !== undefined) throw new Error(`browser bundle imports builtin ${builtin}`);
  if (/^\s*(?:import|export)\s/m.test(source)) {
    throw new Error('browser bundle has module syntax');
  }
  return source;
}

async function executeBrowserBundle(source) {
  const sandbox = {
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    AbortController,
    AbortSignal,
    setTimeout,
    clearTimeout,
    queueMicrotask,
    structuredClone,
    performance,
    console,
  };
  const context = vm.createContext(sandbox, { codeGeneration: { strings: false, wasm: false } });
  if (vm.runInContext('typeof process', context) !== 'undefined') {
    throw new Error('sandbox unexpectedly has process');
  }
  vm.runInContext(source, context);
  const result = await vm.runInContext('globalThis.probeResult', context);
  if (!result.ok) throw new Error(`browser probe failed: ${result.message}`);
}

async function checkPackage(work, requested) {
  const tarball = obtainTarball(work, requested);

  stage('publint --strict');
  run(join(BIN, 'publint'), ['--strict', tarball]);

  stage('attw --profile esm-only');
  run(join(BIN, 'attw'), ['--profile', 'esm-only', tarball]);

  stage('install into isolated consumer');
  const consumer = join(work, 'consumer');
  mkdirSync(consumer);
  writeFileSync(
    join(consumer, 'package.json'),
    JSON.stringify({ name: 'camlock-consumer', private: true, type: 'module' }),
  );
  run('npm', ['install', '--no-audit', '--no-fund', '--ignore-scripts', '--offline', tarball], {
    cwd: consumer,
  });
  if (!existsSync(join(consumer, 'node_modules', 'camlock', 'dist', 'index.js'))) {
    throw new Error('installed package has no dist/index.js');
  }

  mkdirSync(join(consumer, 'out'));
  cpSync(join(PROBE, 'probe.ts'), join(consumer, 'probe.ts'));
  cpSync(join(PROBE, 'run.mjs'), join(consumer, 'out', 'run.mjs'));
  cpSync(join(PROBE, 'browser-probe.mjs'), join(consumer, 'out', 'browser-probe.mjs'));
  writeFileSync(join(consumer, 'platform.ts'), PLATFORM_PROBE);

  typeCheckProfiles(consumer);

  runtimeProbe('node', consumer);
  const required = process.env.CAMLOCK_REQUIRE_PACKAGE_RUNTIMES === '1';
  const nodeFloor = process.env.CAMLOCK_PACKAGE_NODE_FLOOR;
  if (nodeFloor) runtimeProbe(nodeFloor, consumer);
  else if (required) throw new Error('CAMLOCK_PACKAGE_NODE_FLOOR is required');

  for (const [runtime, args] of [
    ['bun', []],
    ['deno', ['run', '--cached-only', '--node-modules-dir=manual']],
  ]) {
    const version = spawnSync(runtime, ['--version'], { encoding: 'utf8' });
    if (!required && version.error?.code === 'ENOENT')
      console.log(`${runtime} not on PATH: skipped`);
    else runtimeProbe(runtime, consumer, args);
  }

  await executeBrowserBundle(bundleBrowser(consumer));
  console.log('package QA passed');
}

async function main() {
  const { tarball } = parseArguments(process.argv.slice(2));
  mkdirSync(CACHE, { recursive: true });
  mkdirSync(NPM_CACHE, { recursive: true });
  const work = mkdtempSync(join(CACHE, 'package-check-'));
  try {
    await checkPackage(work, tarball);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
});
