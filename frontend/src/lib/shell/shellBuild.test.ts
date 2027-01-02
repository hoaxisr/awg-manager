// @vitest-environment node
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { foreignCode } from '../../../vite.shell';

const LIB = join(import.meta.dirname, '..');
const chunk = (...modules: [file: string, exports: string[], length?: number][]) => ({
	modules: Object.fromEntries(modules.map(([file, renderedExports, renderedLength = 1]) => [join(LIB, file), { renderedExports, renderedLength }])),
});

// Мутации: смотреть и выброшенное сборкой; имя без границы `_`; любой каталог `lib/modules`; `prefs.ts` — наравне с
// прочими; только первый кусок; `?…` у стиля не отрезать → красный.
describe('сторож сборки оболочки', () => {
	it('тексты и код компонентов со страницами — находка, названная один раз', () => {
		const chunks = [
			chunk(['paraglide/messages/ru.js', ['m_hello_title', 'm_hellos_x', 'm_phobos_x', 'menu_title']]),
			chunk(
				['paraglide/messages/en.js', ['m_hello_title']],
				['modules/hello/pages/Hello.svelte', ['default']],
				['modules/hello/pages/Hello.svelte?svelte&type=style&lang.css', []],
			),
		];
		expect(foreignCode(['hello', 'terminal'], chunks)).toEqual(['m_hello_title', 'src/lib/modules/hello/pages/Hello.svelte']);
	});

	it('законное в оболочке', () => {
		const chunks = [
			chunk(
				['modules/terminal/prefs.ts', ['forgetSecrets']],
				['modules/phobos/resources.ts', ['PHOBOS_STATE']],
				['modules/hello/resources.ts', [], 0],
				['components/ui/Button.svelte', ['m_hello_title']],
			),
		];
		expect(foreignCode(['hello', 'terminal'], chunks)).toEqual([]);
	});
});
