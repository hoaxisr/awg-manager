import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig, loadEnv } from 'vite';
import { paraglideOptions } from './scripts/paraglide.mjs';
import { componentPages } from './vite.component';

export default defineConfig(({ mode }) => {
	const env = loadEnv(mode, process.cwd(), '');
	const coreTarget = env.VITE_CORE_TARGET;

	return {
		plugins: [
			paraglideVitePlugin(paraglideOptions),
			tailwindcss(),
			sveltekit(),
			svelteTesting(),
			componentPages,
		],
		test: {
			environment: 'jsdom',
			include: ['src/**/*.test.ts'],
			setupFiles: ['src/vitest.setup.ts'],
		},
		server: {
			// Манифесты модулей для lib/modules/routes.ts лежат вне frontend/.
			fs: { allow: ['../rust/crates'] },
			// Всё API и файлы сторонних страниц — ядро 3.0. Без changeOrigin: ядро сверяет Host с Origin.
			proxy: coreTarget ? { '/api': { target: coreTarget, ws: true }, '/_x/': coreTarget } : undefined
		}
	};
});
