// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ESLint } from 'eslint';

// Правило «чужой модуль не импортировать» (MODULES.md §6) — из eslint.config.js.
const eslint = new ESLint({ cwd: new URL('../../../', import.meta.url).pathname });
const FILE = new URL('./hello/index.ts', import.meta.url).pathname;
const PAGE = new URL('../../routes/(m-hello)/hello/+page.svelte', import.meta.url).pathname;

async function restricted(code: string, filePath = FILE): Promise<number> {
	const [r] = await eslint.lintText(code, { filePath });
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

	it('page of module: import from another module is an error', async () => {
		const code = '<script lang="ts">\n\timport x from \'$lib/modules/other/api\';\n\tconsole.log(x);\n</script>\n';
		expect(await restricted(code, PAGE)).toBe(1);
	}, 60_000);

	it('page of module: import from own module is allowed', async () => {
		const code = '<script lang="ts">\n\timport x from \'$lib/modules/hello/api\';\n\tconsole.log(x);\n</script>\n';
		expect(await restricted(code, PAGE)).toBe(0);
	}, 60_000);
});
