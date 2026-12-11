interface ProcessHost {
  readonly process?: { readonly env?: Readonly<Record<string, string | undefined>> };
}

export function readProcessEnv(name: string): string | undefined {
  try {
    const value = (globalThis as ProcessHost).process?.env?.[name];
    return typeof value === 'string' ? value : undefined;
  } catch {
    return undefined;
  }
}
