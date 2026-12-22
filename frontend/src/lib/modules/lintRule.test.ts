// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ESLint } from 'eslint';

// Правило «чужой модуль не импортировать» (MODULES.md §6) — из eslint.config.js.
const eslint = new ESLint({ cwd: new URL('../../../', import.meta.url).pathname });
const FILE = new URL('./hello/index.ts', import.meta.url).pathname;

async function restricted(code: string): Promise<number> {
	const [r] = await eslint.lintText(code, { filePath: FILE });
	return r.messages.filter((x) => x.ruleId === 'no-restricted-imports').length;
}

describe('module import lint rule', () => {
	it('import from another module is an error', async () => {
		expect(await restricted("import x from '$lib/modules/other/api';\nexport { x };\n")).toBe(1);
	}, 60_000);

	it('import from own module and shared ui is allowed', async () => {
		const code = "import x from '$lib/modules/hello/api';\nimport { Button } from '$lib/components/ui';\nexport { x, Button };\n";
		expect(await restricted(code)).toBe(0);
	}, 60_000);
});
