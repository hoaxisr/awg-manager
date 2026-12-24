// Focused lint config: enforce explicit typing over `any` and strip redundant
// `as` casts. Intentionally NARROW — only the type-safety rules, not the full
// recommended set — so runs stay signal-dense for the typing cleanup.
import tseslint from 'typescript-eslint';
import svelteParser from 'svelte-eslint-parser';
import { readdirSync } from 'node:fs';

// Модули лежат в src/lib/modules/<имя>/ (страницы — src/routes/(m-<имя>)/);
// чужого модуля они импортировать не могут (MODULES.md §6).
const moduleNames = readdirSync(new URL('./src/lib/modules', import.meta.url), { withFileTypes: true })
	.filter((e) => e.isDirectory())
	.map((e) => e.name);

// Скобки группы — классом символов: `(m-*)` minimatch понимает как extglob. Имён в пути нет:
// страницы без своего каталога в src/lib/modules тоже под правилом.
const MODULE_FILES = ['src/lib/modules/**', 'src/routes/[(]m-*[)]/**'];

// Ограничение: относительный импорт чужого модуля ('../other/api') правило не
// ловит — паттерн '../*' запретил бы и законные импорты внутри своего каталога.
const foreignModule = (...own) => ({
	group: ['$lib/modules/*', ...own],
	message: 'импорт из чужого модуля запрещён (MODULES.md §6)',
});
const client2x = {
	group: ['$lib/api/client*', '$lib/api/events'],
	message: 'клиент 2.x ядро не понимает: модулю — $lib/api/core (MODULES.md §6)',
};

export default tseslint.config(
	{
		ignores: [
			'build/',
			'build-modules/',
			'.svelte-kit/',
			'dist/',
			'node_modules/',
			'static/',
			'scripts/',
			// Рабочий каталог плагина remember: свой .gitignore у него есть, но
			// eslint идёт не по нему и падал на разборе .ts вне tsconfig — гейт
			// был красным независимо от правок (F328).
			'.remember/',
			'**/*.cjs',
			// Генерированный вывод npm run gen:api — не линтится, как и любой codegen.
			'src/lib/api/schemas.gen.ts',
			// Вывод компилятора Paraglide (npm run i18n:compile) — тоже codegen.
			'src/lib/paraglide/',
			// Вендор-копия фронта mt-c: правится только в метках awgm:, остальное
			// переносится диффом из mt-c — линтить чужой стиль значит копить расхождение.
			'src/lib/firc-ui/',
		],
	},
	{
		// Type-aware pass for plain TS: projectService lets
		// no-unnecessary-type-assertion consult the checker. Fast (~15s).
		files: ['**/*.ts'],
		plugins: { '@typescript-eslint': tseslint.plugin },
		languageOptions: {
			parser: tseslint.parser,
			parserOptions: {
				// tailwind.config.ts sits outside the tsconfig project graph
				// (vite.config.ts is inside it); lint it via the default project.
				projectService: { allowDefaultProject: ['tailwind.config.ts'] },
				tsconfigRootDir: import.meta.dirname,
			},
		},
		rules: {
			'@typescript-eslint/no-explicit-any': 'error',
			'@typescript-eslint/no-unnecessary-type-assertion': 'error',
		},
	},
	{
		// Svelte components: syntactic-only. Enabling projectService here makes
		// the run take 15+ minutes (each component is type-checked through the
		// svelte2tsx pipeline), so type-aware rules for .svelte are left to
		// `npm run check` (svelte-check) and only the syntactic `any` ban runs.
		files: ['**/*.svelte'],
		plugins: { '@typescript-eslint': tseslint.plugin },
		languageOptions: {
			parser: svelteParser,
			parserOptions: {
				parser: tseslint.parser,
				extraFileExtensions: ['.svelte'],
			},
		},
		rules: {
			'@typescript-eslint/no-explicit-any': 'error',
		},
	},
	{
		// Свой запрос и клиент 2.x прошли бы мимо обработки 401 и билета на соединение (MODULES.md §6).
		files: MODULE_FILES,
		rules: {
			'no-restricted-imports': ['error', { patterns: [client2x, foreignModule()] }],
			'no-restricted-syntax': [
				'error',
				...['CallExpression[callee.name="fetch"]', 'CallExpression[callee.property.name="fetch"]'].map((selector) => ({
					selector,
					message: 'запросы модуля — только через apiFor из $lib/api/core (MODULES.md §6)',
				})),
				...['WebSocket', 'EventSource', 'XMLHttpRequest'].flatMap((name) =>
					[`NewExpression[callee.name="${name}"]`, `NewExpression[callee.property.name="${name}"]`].map((selector) => ({
						selector,
						message: `${name} модуль сам не создаёт (MODULES.md §6)`,
					})),
				),
			],
		},
	},
	// Свой каталог модулю разрешён.
	...moduleNames.map((x) => ({
		files: [`src/lib/modules/${x}/**`, `src/routes/(m-${x})/**`],
		rules: {
			'no-restricted-imports': ['error', { patterns: [client2x, foreignModule(`!$lib/modules/${x}`, `!$lib/modules/${x}/**`)] }],
		},
	})),
);
