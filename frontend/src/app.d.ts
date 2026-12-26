// See https://svelte.dev/docs/kit/types#app.d.ts

declare namespace App {
	interface PageState {
		/** Переход по «Выйти»: `/logout` выводит только по нему. */
		logout?: boolean;
	}
}
