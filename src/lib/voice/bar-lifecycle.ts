type Region = 'ui' | 'confirmed' | 'unknown';
type Report = Readonly<{ id: number; audio: 'stopped' | 'unknown'; region: Region; pending: boolean }>;
let serial = 0;
const outstanding = new Map<number, Report>();

export function teardownReports() { return [...outstanding.values()]; }
export function acknowledgeTeardown(id: number) {
  const entry = outstanding.get(id);
  return !!entry && !entry.pending && outstanding.delete(id);
}

export async function observeTeardown(
  audio: { dispose(): boolean } | undefined,
  host: { dispose(): Promise<{ state: Region }> } | undefined
) {
  const id = ++serial;
  let stopped = false;
  try { stopped = audio?.dispose() === true; } catch { /* laporkan unknown */ }
  const status = stopped ? 'stopped' as const : 'unknown' as const;
  outstanding.set(id, Object.freeze({ id, audio: status, region: 'unknown', pending: true }));
  let region: Region = 'unknown';
  try { region = (await host?.dispose())?.state ?? 'unknown'; } catch { /* laporkan unknown */ }
  const report = Object.freeze({ id, audio: status, region, pending: false });
  if (!stopped || region === 'unknown') outstanding.set(id, report);
  else outstanding.delete(id);
  return report;
}
