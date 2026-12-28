<!-- Настройки роутера, которые панель поменяла, а он ещё не записал: идёт запись — точка, отказ — кнопка с
     объяснением. Записаны — ничего: постоянный зелёный огонёк ни о чём не говорит. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { saveRouter } from '$lib/api/routerSave';
	import { ConfirmModal, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { routerSave } from '$lib/stores/routerSave.svelte';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';

	onMount(() => routerSave.watch());

	let open = $state(false);
	const retrying = new Request();
	const status = $derived(routerSave.data);

	async function retry(): Promise<void> {
		if (!(await retrying.run(saveRouter))) notifyActionFailure(m.router_save_retry_failed(), retrying.error);
		open = false;
	}
</script>

{#if status?.state === 'failed'}
	<button type="button" class="failed" aria-label={m.router_save_title()} onclick={() => (open = true)}>
		<StatusDot variant="error" />
		<span class="words">{m.router_save_failed()}</span>
	</button>
{:else if status && status.state !== 'idle'}
	<span class="busy" title={m.router_save_busy()}><StatusDot variant="info" pulse ariaLabel={m.router_save_busy()} /></span>
{/if}

<ConfirmModal
	open={open && status?.state === 'failed'}
	title={m.router_save_title()}
	message={m.router_save_text()}
	secondary={status?.error && m.router_save_reason({ error: status.error })}
	confirmLabel={m.router_save_retry()}
	cancelLabel={m.common_close()}
	variant="primary"
	busy={retrying.busy}
	onConfirm={retry}
	onClose={() => (open = false)}
/>

<style>
	.busy,
	.failed {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 8px;
		min-width: 24px;
		min-height: 32px;
	}

	.failed {
		padding: 0 8px;
		border: 0;
		background: none;
		font: inherit;
		font-size: 14px;
		color: var(--color-error);
		cursor: pointer;
	}

	@media (pointer: coarse) {
		.failed {
			min-width: 40px;
			min-height: 40px;
		}
	}

	/* Рядом с надписью, колокольчиком и шестерёнкой слова не помещаются. */
	@media (max-width: 600px) {
		.words {
			display: none;
		}
	}
</style>
