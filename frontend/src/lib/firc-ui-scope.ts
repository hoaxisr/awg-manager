// Глобальные правила вендор-копии mt-c (`:global(...)` в <style>, её .css) после
// сборки — обычные правила без области: `.confirm`, `.footer`… совпадают с
// классами панели и перекрашивают её диалоги. Плагин PostCSS (vite.config.ts)
// привязывает их к корню копии. :where() не меняет специфичность — каскад внутри
// копии остаётся как в mt-c; её порталы рисуются в .firc-ui-layer внутри .firc-ui.
import type { AtRule, Plugin } from 'postcss';

const COPY = '/src/lib/firc-ui/';

function scope(selector: string): string {
	// .svelte-xxx — scoped-правило компонента, уже привязано к своей разметке;
	// html.dnd-dragging — класс библиотеки перетаскивания на время жеста.
	if (/\.svelte-[\w-]+|\.firc-ui\b|^(:root|html|body)\b/.test(selector)) return selector;
	return `:where(.firc-ui) ${selector}`;
}

export const fircUiScope = (): Plugin => ({
	postcssPlugin: 'firc-ui-scope',
	Once(root, { result }) {
		const from = (result.opts.from ?? '').replace(/\\/g, '/');
		// `X.svelte.vite-preprocess.css` — проход vitePreprocess по исходному <style>:
		// там ещё :global(...), префикс сломал бы компиляцию. Ждём CSS после неё
		// (`X.svelte?svelte&type=style&lang.css`).
		if (!from.includes(COPY) || /\.svelte(\.vite-preprocess\.css)?$/.test(from)) return;
		root.walkRules((rule) => {
			const parent = rule.parent;
			if (parent?.type === 'rule') return; // вложенное — наследует привязку родителя
			if (parent?.type === 'atrule' && /keyframes$/i.test((parent as AtRule).name)) return;
			rule.selectors = rule.selectors.map(scope);
		});
	},
});
