// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ESLint } from 'eslint';

// Правило «чужой модуль не импортировать» (MODULES.md §6) — из eslint.config.js.
const eslint = new ESLint({ cwd: new URL('../../../', import.meta.url).pathname });
const FILE = new URL('./hello/index.ts', import.meta.url).pathname;
const PAGE = new URL('../../routes/(m-hello)/hello/+page.svelte', import.meta.url).pathname;

async function restricted(code: string, filePath = FILE, rule = 'no-restricted-imports'): Promise<number> {
	const [r] = await eslint.lintText(code, { filePath });
	return r.messages.filter((x) => x.ruleId === rule).length;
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

describe('module transport lint rule', () => {
	const own = (code: string, path = FILE) => restricted(code, path, 'no-restricted-syntax');

	it.each([
		"export const x = fetch('/api/m/hello/note');\n",
		"export const x = window.fetch('/api/m/hello/note');\n",
		"export const x = new WebSocket('ws://h/');\n",
		"export const x = new window.WebSocket('ws://h/');\n",
		"export const x = new EventSource('/api/events');\n",
		'export const x = new XMLHttpRequest();\n',
	])('own request is an error: %s', async (code) => {
		expect(await own(code)).toBe(1);
	}, 60_000);

	it('page of module: own request is an error', async () => {
		expect(await own('<script lang="ts">\n\tvoid fetch(\'/api/m/hello/note\');\n</script>\n', PAGE)).toBe(1);
	}, 60_000);

	it('pages without their own lib/modules directory are covered', async () => {
		const page = new URL('../../routes/(m-nolib)/nolib/+page.svelte', import.meta.url).pathname;
		expect(await own('<script lang="ts">\n\tvoid fetch(\'/x\');\n</script>\n', page)).toBe(1);
		const code = '<script lang="ts">\n\timport x from \'$lib/modules/hello/api\';\n\timport { api } from \'$lib/api/client\';\n\tconsole.log(x, api);\n</script>\n';
		expect(await restricted(code, page)).toBe(2);
	}, 60_000);

	it.each(['client', 'clientCore', 'clientSystem', 'events'])('2.x client is an error: %s', async (name) => {
		const code = `import * as x from '$lib/api/${name}';\n`;
		expect(await restricted(`${code}export { x };\n`)).toBe(1);
		expect(await restricted(`<script lang="ts">\n\t${code}\tconsole.log(x);\n</script>\n`, PAGE)).toBe(1);
	}, 60_000);

	it('apiFor is allowed', async () => {
		const code = "import { apiFor } from '$lib/api/core';\nconst api = apiFor('hello');\nexport const x = [api.get('/note'), api.ws('/ws')];\n";
		expect(await own(code)).toBe(0);
		expect(await restricted(code)).toBe(0);
	}, 60_000);
});
