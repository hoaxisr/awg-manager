import postcss from 'postcss';
import { describe, expect, it } from 'vitest';
import { fircUiScope } from './firc-ui-scope';

const run = (css: string, from: string) => postcss([fircUiScope()]).process(css, { from }).css;
const COPY = '/x/frontend/src/lib/firc-ui/components/feedback/ConfirmDialog.svelte?svelte&type=style&lang.css';

describe('firc-ui-scope: глобальные правила копии mt-c не выходят за .firc-ui', () => {
	it(':global-правило копии получает префикс, scoped и уже привязанные — нет', () => {
		expect(run('.confirm{position:fixed}', COPY)).toBe(':where(.firc-ui) .confirm{position:fixed}');
		expect(run('.a, [data-dialog-content] textarea{}', COPY)).toBe(':where(.firc-ui) .a, :where(.firc-ui) [data-dialog-content] textarea{}');
		expect(run('.ico.svelte-1abc{}', COPY)).toBe('.ico.svelte-1abc{}');
		expect(run('.firc-ui{--accent:red}', COPY)).toBe('.firc-ui{--accent:red}');
		expect(run('html.dnd-dragging *{cursor:grabbing}', COPY)).toBe('html.dnd-dragging *{cursor:grabbing}');
	});

	it('внутри @media префикс есть, в @keyframes и во вложенных правилах — нет', () => {
		expect(run('@media (max-width:600px){.confirm{width:100%}}', COPY)).toBe('@media (max-width:600px){:where(.firc-ui) .confirm{width:100%}}');
		expect(run('@keyframes spin{from{opacity:0}to{opacity:1}}', COPY)).toBe('@keyframes spin{from{opacity:0}to{opacity:1}}');
		expect(run('.btn{&.fail{color:red}}', COPY)).toBe(':where(.firc-ui) .btn{&.fail{color:red}}');
	});

	it('препроцессор <style> (исходник с :global) не трогает — только скомпилированный CSS', () => {
		const src = ':global(.confirm.danger) .ico{}';
		expect(run(src, '/x/frontend/src/lib/firc-ui/components/feedback/ConfirmDialog.svelte.vite-preprocess.css')).toBe(src);
	});

	it('CSS панели не трогает', () => {
		expect(run('.confirm{}', '/x/frontend/src/lib/components/fakeip/ConfirmSwitch.svelte?svelte&type=style&lang.css')).toBe('.confirm{}');
	});
});
