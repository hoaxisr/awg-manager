<!-- Отказ операции над компонентом: что случилось, совет, «Повторить» и «Удалить всё равно». -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { applySet, installModule, uninstallModule } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { Request } from '$lib/utils/request.svelte';
	import type { Swap } from './replace';
	import { refusal, type Failure } from './view';
	import Plate from '$lib/components/ui/Plate.svelte';

	interface Props {
		/** Без `actions` — только слова (отказ стороннего): действия тогда в `children`. */
		failure: Pick<Failure, 'title' | 'text' | 'hint' | 'technical'> & Partial<Failure>;
		title?: (name: string) => string;
		/** Идёт операция: повторить сейчас нельзя. */
		operating?: boolean;
		reload?: () => Promise<unknown>;
		/** Замена движка пошла снова. */
		onswap?: (swap: Swap) => void;
		children?: Snippet;
	}

	let { failure, title = (name) => name, operating = false, reload, onswap, children }: Props = $props();

	const retries = new Request();
	let forcing = $state(false);

	async function again(force?: boolean): Promise<void> {
		const { name = '', settings, swap } = failure;
		await retries.run(async () => {
			if (swap && !force) {
				await applySet([swap.next], [{ name: swap.old, settings: swap.settings }]);
				onswap?.({ old: swap.old, next: swap.next });
			} else await (settings ? uninstallModule(name, settings, force) : installModule(name));
			await reload?.();
		});
	}

	function force(): void {
		forcing = false;
		void again(true);
	}
</script>

<Plate tone="error" role="alert" class="failure">
	<p>{failure.title}: {failure.text}.</p>
	{#if failure.hint}<p class="hint">{failure.hint}</p>{/if}
	{#if failure.technical !== failure.text}
		<details><summary>{m.failure_details()}</summary>{failure.technical}</details>
	{/if}
	{#if failure.actions?.length}
		<div class="kv-links">
			{#if failure.actions.includes('retry')}
				<Button variant="link" disabled={retries.busy || operating} onclick={() => void again()}
					>{m.common_retry()}</Button
				>
			{/if}
			{#if failure.actions.includes('force')}
				<Button variant="link" disabled={retries.busy || operating} onclick={() => (forcing = true)}
					>{m.components_force()}</Button
				>
			{/if}
		</div>
	{/if}
	{#if retries.error}
		<SaveError title={m.failure_not_done()} {...refusal(retries.error, title)} />
	{/if}
	{@render children?.()}
</Plate>

<ConfirmModal
	open={forcing}
	title={m.components_uninstall_title({ name: title(failure.name ?? '') })}
	message={failure.forceWarning ?? ''}
	secondary={failure.settings === 'delete' ? m.components_own_settings_deleted() : m.components_own_settings_kept()}
	confirmLabel={m.components_force()}
	onConfirm={force}
	onClose={() => (forcing = false)}
/>

<style>
	p {
		margin: 0;
	}

	.hint {
		margin-top: 2px;
		color: var(--color-text-secondary);
	}

	details {
		margin-top: 6px;
		font-size: 12px;
		color: var(--color-text-secondary);
		white-space: pre-wrap;
	}

	summary {
		cursor: pointer;
	}

	:global(.failure .save-error) {
		margin-top: 10px;
	}
</style>
