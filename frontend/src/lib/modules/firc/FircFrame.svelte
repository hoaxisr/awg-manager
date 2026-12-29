<!-- Общий верх страниц firc: состояние пакета и службы, шапка, плашки; содержимое — у страницы. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import { BackLink, ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { errorView } from './errors';
	import FircBar, { type BarAction } from './FircBar.svelte';
	import { loadGroups, readGroups, saveGroups, type GroupsFile } from './groupsFile';
	import OwnPlate from './OwnPlate.svelte';
	import PackagePlate from './PackagePlate.svelte';
	import { FircStatusStore } from './status.svelte';
	import { barView, opText, type BarView } from './statusView';

	interface Props {
		/** Без него заголовок — название пункта меню. */
		title?: string;
		/** Куда ведёт ссылка над заголовком. */
		back?: { href: string; label: string };
		description?: string;
		/** Выключатель и меню; без них — только состояние операции. */
		bar?: boolean;
		/** Второй доводом — действия модуля: «Перезапустить» со страницы. */
		children: Snippet<[BarView, FircStatusStore]>;
	}

	let { title, back, description, bar = false, children }: Props = $props();

	const store = new FircStatusStore();
	onMount(() => store.start());

	const status = $derived(store.status);
	const view = $derived(status && barView(status, store.daemonAnswers));
	const busy = $derived(store.busy !== null || (status?.op.busy ?? false));

	/** Отказ действия с группами: состояния службы он не меняет. */
	let fileError = $state.raw<unknown>(null);
	let working = $state(false);
	let picked = $state.raw<GroupsFile | null>(null);
	let asking = $state(false);
	let input: HTMLInputElement;

	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	const fileRefusal = $derived(
		fileError === null ? null : fileError === 'bad' ? { text: m.m_firc_load_bad(), details: null, tone: 'error' as const } : errorView(fileError),
	);
	/** Прошлый отказ: свой уже показан, а при чужом владении ничего и не делали. */
	const before = $derived(
		refusal || (view?.readonly && status?.state === 'ready') || status?.op.busy ? undefined : (status?.lastError ?? status?.op.error),
	);

	async function withFile(job: () => Promise<unknown>) {
		working = true;
		fileError = null;
		try {
			await job();
		} catch (e) {
			fileError = e;
		}
		working = false;
	}

	function act(kind: BarAction) {
		if (kind === 'save') void withFile(saveGroups);
		else if (kind === 'load') input.click();
		else if (kind === 'giveBack') asking = true;
		else void store.act(kind);
	}

	async function choose() {
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		picked = readGroups(await file.text());
		fileError = picked ? null : 'bad';
	}
</script>

<PageContainer>
	{#if back}<div class="back"><BackLink href={back.href} label={back.label} /></div>{/if}
	<PageHeader {title} {description} />

	{#if store.error}
		<LoadError title={m.m_firc_load_status()} error={store.error} onretry={store.load} />
	{/if}

	{#if !status || !view}
		{#if !store.error}<LoadingSpinner />{/if}
	{:else if status.state !== 'ready'}
		<PackagePlate {status} {busy} onaction={(kind) => void store.act(kind)} />
		{@render outcome()}
	{:else}
		{#if bar}
			<FircBar {status} {view} busy={busy || working} onaction={act} />
		{:else if status.op.busy}
			<p class="kv-muted" role="status">{opText(status.op)}</p>
		{/if}
		{#if view.readonly}
			<OwnPlate {busy} stopped={view.stopped} onadopt={() => void store.act('adopt')} />
		{/if}
		{@render outcome()}
		<div class="content">{@render children(view, store)}</div>
	{/if}
</PageContainer>

{#snippet outcome()}
	{#each [refusal, fileRefusal] as r}
		{#if r}<Notice tone={r.tone} details={r.details}>{r.text}</Notice>{/if}
	{/each}
	{#if before}
		<Notice tone="warn" details={before}>{m.m_firc_last_error()}</Notice>
	{/if}
{/snippet}

<input bind:this={input} type="file" accept="application/json,.json" hidden onchange={choose} />

<ConfirmModal
	open={asking}
	title={m.m_firc_give_back_title()}
	message={m.m_firc_give_back_text()}
	confirmLabel={m.m_firc_give_back()}
	variant="primary"
	onConfirm={() => {
		asking = false;
		void store.act('giveBack');
	}}
	onClose={() => (asking = false)}
/>

<ConfirmModal
	open={picked !== null}
	title={m.m_firc_load_title()}
	message={m.m_firc_load_text({ count: picked?.groups.length ?? 0 })}
	confirmLabel={m.m_firc_load_confirm()}
	onConfirm={() => {
		const file = picked;
		picked = null;
		if (file) void withFile(() => loadGroups(file));
	}}
	onClose={() => (picked = null)}
/>

<style>
	/* Отступ внутри ссылки: стрелка — по левому краю заголовка. */
	.back {
		margin: 0 0 6px -10px;
	}

	.content {
		margin-top: 18px;
	}
</style>
