// Сборка страниц одного компонента в его собственный бандл (MODULES.md §6):
//   npm run build:component <имя>   →  build-modules/<имя>/ui/index.js, index.css и куски
// Общий код панели входит копией; то, что на вкладке обязано быть одним, подменяет lib/modkit.
import { svelte, vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import { join, relative } from 'node:path';
import type { CompileOptions } from 'svelte/compiler';
import { createServer, type InlineConfig, type Plugin } from 'vite';

const root = import.meta.dirname;
const lib = join(root, 'src/lib');
const modkit = join(lib, 'modkit');

/** Модуль панели → замена в lib/modkit. */
const SWAPS: Record<string, string> = {
	'$app/environment': 'environment.ts',
	'$app/navigation': 'navigation.ts',
	'$app/state': 'state.svelte.ts',
	'$app/stores': 'stores.ts',
	'api/core.ts': 'core.ts',
	'api/events.ts': 'events.ts',
	'components/layout/menuTitle.svelte.ts': 'menuTitle.ts',
	'stores/coreAuth.ts': 'coreAuth.ts',
	'stores/notificationCenter.ts': 'notificationCenter.ts',
	'stores/notifications.ts': 'notifications.ts',
	'stores/storeRegistry.ts': 'storeRegistry.ts',
	'utils/serverClock.ts': 'serverClock.ts',
};

const swaps: Plugin = {
	name: 'awgm:modkit-swaps',
	enforce: 'pre',
	async resolveId(source, importer, options) {
		if (source.startsWith('$app/')) {
			if (!SWAPS[source]) throw new Error(`${source}: нет замены в lib/modkit (импорт из ${importer})`);
			return join(modkit, SWAPS[source]);
		}
		// Замены берут у настоящих модулей типы и функции без состояния: те должны остаться целиком настоящими.
		if (!importer || importer.startsWith(modkit) || SWAPS[relative(lib, importer)]) return null;
		const found = await this.resolve(source, importer, { ...options, skipSelf: true });
		const swap = found && SWAPS[relative(lib, found.id)];
		return swap ? join(modkit, swap) : null;
	},
};

function config(compilerOptions: CompileOptions = {}): InlineConfig {
	return {
		root,
		configFile: false,
		publicDir: false,
		resolve: { alias: { $lib: lib } },
		plugins: [
			swaps,
			svelte({ configFile: false, preprocess: vitePreprocess(), compilerOptions }),
		],
	};
}

/** Сборка в `outDir`. */
export function buildConfig(name: string, outDir = `build-modules/${name}/ui`): InlineConfig {
	const src = join(root, 'src/');
	return {
		// По умолчанию метка стиля — от имени файла: кнопка прежнего выпуска из бандла и нынешняя из панели
		// делили бы один класс, и правила одной ложились бы на другую.
		...config({ cssHash: ({ hash, css, filename }) => `awgm-${hash(`${filename}${css}`)}` }),
		base: './',
		build: {
			outDir,
			emptyOutDir: true,
			cssCodeSplit: false,
			modulePreload: false,
			rollupOptions: {
				input: join(lib, 'modules', name, 'entry.ts'),
				preserveEntrySignatures: 'strict',
				// Побочных действий при импорте у нашего кода нет: через `layout/index.ts` в бандл
				// иначе попадали бы шапка, меню и форма входа.
				treeshake: { moduleSideEffects: (id) => !id.startsWith(src) || id.includes('.css') },
				output: {
					entryFileNames: 'index.js',
					chunkFileNames: '[name]-[hash].js',
					// Имя стиля знает lib/modkit: он и подключает файл.
					assetFileNames: ({ names }) => (names.some((n) => n.endsWith('.css')) ? 'index.css' : '[name]-[hash][extname]'),
				},
			},
		},
	};
}

/** Адрес исходников страниц компонентов в `npm run dev`. */
const DEV_BASE = '/_c/';

/**
 * `npm run dev`: страницы компонентов отдаёт второй сервер Vite — с теми же подстановками, что в бандле.
 * Поднимается, когда их впервые спросили.
 */
export const componentPages: Plugin = {
	name: 'awgm:component-pages',
	apply: 'serve',
	configureServer(panel) {
		let pages: ReturnType<typeof createServer> | undefined;
		panel.middlewares.use((req, res, next) => {
			if (!req.url?.startsWith(DEV_BASE)) return next();
			pages ??= createServer({
				...config(),
				base: DEV_BASE,
				appType: 'custom',
				cacheDir: 'node_modules/.vite-components',
				server: { middlewareMode: true, hmr: panel.httpServer ? { server: panel.httpServer } : false },
			});
			pages.then((server) => server.middlewares(req, res, next), next);
		});
		panel.httpServer?.on('close', () => void pages?.then((server) => server.close()));
	},
};
