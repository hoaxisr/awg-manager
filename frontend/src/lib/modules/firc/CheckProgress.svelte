<!-- Ход идущей проверки или подбора и то, что с ними можно сделать. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CheckStore } from './checkStore.svelte';
	import { runText } from './checkWords';
	import { errorView } from './errors';

	interface Props {
		store: CheckStore;
		/** Что открыто в этом окне: другое идущее называется чужим. */
		mode: 'check' | 'find';
	}

	let { store, mode }: Props = $props();

	const check = $derived(store.check);
	const own = $derived(check?.mode === mode);
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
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
				<Button variant="link" onclick={() => void store.load()}>{m.m_firc_refresh()}</Button>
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
