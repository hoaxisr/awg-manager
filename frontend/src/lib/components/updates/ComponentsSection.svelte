<!-- Раздел «Компоненты»: установленные, ход установки, отказы. Меняют набор — в окне (`onpick`). -->
<script lang="ts">
	import { abortOperation, installModule, moduleAction, uninstallModule, type KeepSettings } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, ConfirmModal, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { formatBytes } from '$lib/utils/format';
	import ComponentStateModal from './ComponentStateModal.svelte';
	import type { ComponentsState } from './componentsState.svelte';
	import { Request } from './request.svelte';
	import { failures, refusal, tableRows, titleOf, type Failure, type TableRow } from './view';

	interface Props {
		state: ComponentsState;
		/** Открыть окно набора; там же ход и итог загрузки стороннего. */
		onpick: () => void;
	}

	// `state` в разметке занял бы имя руны.
	let { state: components, onpick }: Props = $props();

	const DOT: Record<Exclude<TableRow['tone'], 'busy'>, StatusDotVariant> = { ok: 'success', err: 'error', warn: 'warning', off: 'muted' };

	const list = $derived(components.list ?? []);
	const catalog = $derived(components.catalog);
	const rows = $derived(catalog ? tableRows(list, catalog, components.progress, locale.current) : []);
	const failed = $derived(catalog ? failures(list, catalog, locale.current) : []);
	const title = (name: string) => (catalog ? titleOf(name, list, catalog, locale.current) : name);

	// Загрузка стороннего набора не меняет: она идёт и отменяется в окне.
	const operation = $derived(catalog?.operation && catalog.operation.kind !== 'probe' ? catalog.operation : null);
	const removing = $derived(
		operation !== null && (operation.steps.length > 0 ? operation.steps : [operation]).every((s) => s.kind === 'uninstall'),
	);

	/** Отменённая операция: кнопка занята, пока она не закончится. */
	let abortedId = $state<number | null>(null);
	const aborting = $derived(operation !== null && operation.id === abortedId);
	const aborts = new Request();

	async function abort(id: number): Promise<void> {
		if (abortedId === id) return;
		abortedId = id;
		if (!(await aborts.run(() => abortOperation(id)))) abortedId = null;
		await components.reload();
	}

	/** Чьё окно причины открыто. */
	let openName = $state<string | null>(null);
	const openRow = $derived(list.find((r) => r.name === openName));
	const openShown = $derived(rows.find((r) => r.name === openName));
	const acts = new Request();

	/** Поставить заново или обновить. Сторонний сначала скачивается: показать и подтвердить — в окне набора. */
	async function install(name: string): Promise<void> {
		await installModule(name);
		if (list.some((r) => r.name === name && r.source === 'thirdParty')) onpick();
	}

	async function act(name: string, action: string, settings: KeepSettings): Promise<void> {
		const done = await acts.run(async () => {
			if (action === 'install') await install(name);
			else if (action === 'uninstall') await uninstallModule(name, settings);
			else await moduleAction(name, action as 'start' | 'stop' | 'reset');
		});
		if (done) openName = null;
		await components.reload();
	}

	/** Повтор и «Удалить всё равно» — у плашки отказа. */
	const retries = new Request();
	let retried = $state<string | null>(null);
	let forcing = $state<Failure | null>(null);

	async function retry(name: string, send: () => Promise<unknown>): Promise<void> {
		retried = name;
		await retries.run(async () => {
			await send();
			await components.reload();
		});
	}

	function force(): void {
		if (!forcing) return;
		const { name } = forcing;
		forcing = null;
		void retry(name, () => uninstallModule(name, 'keep', true));
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.components_title()}</h2>
	<p class="kv-desc">{m.components_desc()}</p>

	{#if components.reloadError}
		<LoadError title={m.components_reload_failed()} error={components.reloadError} onretry={() => components.reload()} />
	{/if}

	{#each failed as f (f.name)}
		<div class="failure" role="alert">
			<p>{f.title}: {f.text}.</p>
			{#if f.hint}<p class="hint">{f.hint}</p>{/if}
			{#if f.technical !== f.text}
				<details><summary>{m.failure_details()}</summary>{f.technical}</details>
			{/if}
			{#if f.actions.length}
				<div class="kv-links">
					{#if f.actions.includes('retry')}
						<button
							type="button"
							class="kv-link"
							disabled={retries.busy || Boolean(catalog?.operation)}
							onclick={() => void retry(f.name, () => (f.kind === 'uninstall' ? uninstallModule(f.name, 'keep') : install(f.name)))}
							>{m.common_retry()}</button
						>
					{/if}
					{#if f.actions.includes('force')}
						<button
							type="button"
							class="kv-link"
							disabled={retries.busy || Boolean(catalog?.operation)}
							onclick={() => (forcing = f)}>{m.components_force()}</button
						>
					{/if}
				</div>
			{/if}
			{#if retried === f.name && retries.error}
				<SaveError title={m.failure_not_done()} {...refusal(retries.error, title)} />
			{/if}
		</div>
	{/each}

	{#if rows.length}
		<table class="kv-table components">
			<thead>
				<tr>
					<th>{m.components_col_name()}</th>
					<th>{m.components_col_state()}</th>
					<th>{m.components_col_size()}</th>
				</tr>
			</thead>
			<tbody>
				{#each rows as row (row.name)}
					<tr>
						<td>
							{#if row.href}<a class="kv-link" href={row.href}>{row.title}</a>{:else}{row.title}{/if}
							{#if row.thirdParty}<span class="kv-muted">{m.components_third_party()}</span>{/if}
							{#if row.description}<span class="desc">{row.description}</span>{/if}
						</td>
						<td>
							<span class="status">
								{#if row.tone === 'busy'}<LoadingSpinner size="sm" />{:else}<StatusDot variant={DOT[row.tone]} />{/if}
								<span>{row.status}</span>
								{#if row.more}
									<button
										type="button"
										class="kv-link"
										aria-label={row.more === 'reason'
											? m.components_reason_of({ name: row.title })
											: m.components_details_of({ name: row.title })}
										onclick={() => {
											acts.error = null;
											openName = row.name;
										}}>{row.more === 'reason' ? m.components_more_reason() : m.components_more_details()}</button
									>
								{/if}
							</span>
						</td>
						<td>{row.diskBytes === null ? '—' : formatBytes(row.diskBytes, 1)}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	{:else}
		<div class="kv-plate">{m.components_empty()}</div>
	{/if}

	{#if operation}
		{#if operation.cancellable || aborting}
			<div class="kv-actions">
				<Button variant="outline-primary" size="md" loading={aborting} onclick={() => void abort(operation.id)}>
					{removing ? m.components_cancel_removal() : m.components_cancel_install()}
				</Button>
			</div>
		{/if}
		<p class="leave">{removing ? m.components_leave_removal() : m.components_leave_install()}</p>
	{:else}
		<div class="kv-actions">
			<Button variant="outline-primary" size="md" onclick={onpick}>{m.components_change_set()}</Button>
		</div>
	{/if}
	{#if aborts.error}<SaveError title={m.failure_not_done()} {...refusal(aborts.error, title)} />{/if}
</section>

{#if openRow && openShown}
	<ComponentStateModal
		row={openRow}
		shown={openShown}
		busy={acts.busy}
		{...refusal(acts.error, title)}
		onaction={(action, settings) => void act(openRow.name, action, settings)}
		onclose={() => (openName = null)}
	/>
{/if}

<ConfirmModal
	open={forcing !== null}
	title={m.components_uninstall_title({ name: forcing ? title(forcing.name) : '' })}
	message={m.components_force_message()}
	confirmLabel={m.components_force()}
	onConfirm={force}
	onClose={() => (forcing = null)}
/>

<style>
	.failure {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--color-error-border);
		border-radius: var(--radius-sm);
		background: var(--color-error-tint);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

	.failure p {
		margin: 0;
	}

	.failure .hint {
		margin-top: 2px;
		color: var(--color-text-secondary);
	}

	.failure details {
		margin-top: 6px;
		font-size: 12px;
		color: var(--color-text-secondary);
		white-space: pre-wrap;
	}

	.failure summary {
		cursor: pointer;
	}

	.failure :global(.save-error) {
		margin-top: 10px;
	}

	.components td {
		vertical-align: top;
		overflow-wrap: anywhere;
	}

	.desc {
		display: block;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.status {
		display: inline-flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 8px;
	}

	.kv-actions {
		margin-top: 20px;
	}

	.leave {
		margin: 14px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
