<!-- Окно «Найти неисправность»: проверки диагностики для одного туннеля; начинаются с открытием. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { runDiagnostics } from '$lib/api/diagnostics';
	import CheckTable from '$lib/components/diagnostics/CheckTable.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Modal } from '$lib/components/ui';
	import { diagnostics } from '$lib/stores/diagnostics.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: { id: string; name: string };
		onclose: () => void;
	}

	let { tunnel, onclose }: Props = $props();

	const starting = new Request();
	const checks = $derived(
		starting.busy ? null : diagnostics.data?.groups.find((g) => g.tunnel?.id === tunnel.id)?.checks,
	);

	// Перечитать до показа: событие о начале может прийти позже ответа, а в прежних данных — прошлый итог.
	const start = () =>
		starting.run(async () => {
			await runDiagnostics({ tunnel: tunnel.id });
			await diagnostics.reload();
		});

	onMount(() => {
		void start();
		return diagnostics.watch();
	});
</script>

<Modal open title={m.tunnel_diag_title({ name: tunnel.name })} {onclose} size="lg">
	{#if starting.error}
		<LoadError title={m.diag_start_failed()} error={starting.error} onretry={() => void start()} />
	{:else if checks}
		<CheckTable {checks} />
	{:else}
		<LoadingSpinner message={m.diag_checking()} />
	{/if}
	{#snippet actions()}
		<Button variant="secondary" disabled={!checks} onclick={() => void start()}>{m.diag_again()}</Button>
	{/snippet}
</Modal>
