<!-- Отказ операции над компонентом: что случилось, совет, «Повторить» и «Удалить всё равно». -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { installModule, uninstallModule } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { ConfirmModal } from '$lib/components/ui';
	import { Request } from './request.svelte';
	import { refusal, type Failure } from './view';

	interface Props {
		/** Без `actions` — только слова (отказ стороннего): действия тогда в `children`. */
		failure: Pick<Failure, 'title' | 'text' | 'hint' | 'technical'> & Partial<Failure>;
		title?: (name: string) => string;
		/** Идёт операция: повторить сейчас нельзя. */
		operating?: boolean;
		reload?: () => Promise<unknown>;
		children?: Snippet;
	}

	let { failure, title = (name) => name, operating = false, reload, children }: Props = $props();

	const retries = new Request();
	let forcing = $state(false);

	async function again(force?: boolean): Promise<void> {
		const { name = '', settings } = failure;
		await retries.run(async () => {
			await (settings ? uninstallModule(name, settings, force) : installModule(name));
			await reload?.();
		});
	}

	function force(): void {
		forcing = false;
		void again(true);
	}
</script>

<div class="failure" role="alert">
	<p>{failure.title}: {failure.text}.</p>
	{#if failure.hint}<p class="hint">{failure.hint}</p>{/if}
	{#if failure.technical !== failure.text}
		<details><summary>{m.failure_details()}</summary>{failure.technical}</details>
	{/if}
	{#if failure.actions?.length}
		<div class="kv-links">
			{#if failure.actions.includes('retry')}
				<button type="button" class="kv-link" disabled={retries.busy || operating} onclick={() => void again()}
					>{m.common_retry()}</button
				>
			{/if}
			{#if failure.actions.includes('force')}
				<button type="button" class="kv-link" disabled={retries.busy || operating} onclick={() => (forcing = true)}
					>{m.components_force()}</button
				>
			{/if}
		</div>
	{/if}
	{#if retries.error}
		<SaveError title={m.failure_not_done()} {...refusal(retries.error, title)} />
	{/if}
	{@render children?.()}
</div>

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
	.failure {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--ndwu-color-red-15);
		border-radius: var(--radius-sm);
		background: var(--ndwu-color-red-10);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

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

	.failure :global(.save-error) {
		margin-top: 10px;
	}
</style>
