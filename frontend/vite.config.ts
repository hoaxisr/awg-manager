import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { svelteTesting } from '@testing-library/svelte/vite';
import { fileURLToPath, URL } from 'node:url';
import { defineConfig, loadEnv } from 'vite';
import { paraglideOptions } from './scripts/paraglide.mjs';
import { fircUiScope } from './src/lib/firc-ui-scope';

export default defineConfig(({ mode }) => {
	const env = loadEnv(mode, process.cwd(), '');
	const coreTarget = env.VITE_CORE_TARGET;

	return {
		plugins: [
			paraglideVitePlugin(paraglideOptions),
			tailwindcss(),
			sveltekit(),
			svelteTesting(),
		],
		css: {
			postcss: { plugins: [fircUiScope()] },
		},
		test: {
			environment: 'jsdom',
			include: ['src/**/*.test.ts'],
			setupFiles: ['src/vitest.setup.ts'],
		},
		resolve: {
			alias: {
				// Filesystem-absolute paths so esbuild's optimize-deps can
				// resolve the shim during pre-bundle. The previous "/src/..."
				// pseudo-root only works through Vite's own resolver and
				// crashed esbuild with "Cannot read file: /src/...".
				'node:dns/promises': fileURLToPath(new URL('./src/lib/shims/node-dns-promises.ts', import.meta.url)),
				'dns/promises': fileURLToPath(new URL('./src/lib/shims/node-dns-promises.ts', import.meta.url))
			}
		},
		server: {
			// Манифесты модулей для lib/modules/routes.ts лежат вне frontend/.
			fs: { allow: ['../rust/crates'] },
			// Всё API и файлы сторонних страниц — ядро 3.0. Без changeOrigin: ядро сверяет Host с Origin.
			proxy: coreTarget ? { '/api': { target: coreTarget, ws: true }, '/_x/': coreTarget } : undefined
		}
	};
});
