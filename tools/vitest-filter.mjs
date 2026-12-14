// Maps the TEST_PLAN form `pnpm test --filter <name>` onto vitest's positional file filter.
import { spawnSync } from 'node:child_process';

const args = process.argv.slice(2).filter((arg) => arg !== '--filter');
const result = spawnSync('pnpm', ['exec', 'vitest', 'run', ...args], { stdio: 'inherit', shell: true });
process.exit(result.status ?? 1);
