import { tick } from 'svelte';

/** Дать отработать ответам подменённых запросов. */
export async function flush() {
	for (let i = 0; i < 30; i++) await tick();
}
