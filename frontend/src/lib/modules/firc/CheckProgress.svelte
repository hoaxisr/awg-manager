<!-- Ход идущей проверки или подбора и то, что с ними можно сделать. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { ApiError } from '$lib/api/core';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CheckStore } from './checkStore.svelte';
	import { runText } from './checkWords';
	import { errorView } from './errors';

	interface Props {
		store: CheckStore;
		/** Что открыто в этом окне: другое идущее называется чужим. */
		mode: 'check' | 'find';
		/** Окно встроенных способов: его проверка и проверка вставки друг другу чужие. */
		builtin?: boolean;
	}

	let { store, mode, builtin = false }: Props = $props();

	const check = $derived(store.check);
	// Подбор у всех один и тот же; строки проверки — только от своей вставки или своего встроенного.
	const own = $derived(check?.mode === mode && (mode === 'find' || (check.id === store.mine.id && !!store.mine.way === builtin)));
	const refusal = $derived.by(() => {
		const e = store.actionError;
		if (e === null) return null;
		// `fircd` до 1.1.0 не знает `builtin` и отказывает за отсутствие `pick`.
		if (builtin && e instanceof ApiError && e.details?.arg === 'pick') return { text: m.m_firc_check_old(), details: e.message };
		return errorView(e);
	});
	const lost = $derived(store.error === null ? null : errorView(store.error));
</script>

{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
{#if lost}<Notice tone="warn" details={lost.details}>{m.m_firc_check_lost()}</Notice>{/if}
{#if check && (own || store.running) && runText(check)}
	<div class="run">
		<p role="status">{own ? runText(check) : m.m_firc_run_other()}</p>
		{#if store.running}
			<div class="kv-actions">
				<Button size="md" disabled={store.pending.has('run')} onclick={() => void store.stop()}>{m.m_firc_stop()}</Button>
			</div>
		{/if}
	</div>
{/if}

<style>
	.run {
		margin: 12px 0;
	}

	p {
		margin: 0;
	}
</style>
