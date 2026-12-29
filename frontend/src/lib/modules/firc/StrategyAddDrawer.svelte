<!-- Свой способ текстом: разобрать вставленное, проверить на сайтах и сохранить годное. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { get } from 'svelte/store';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Input, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Request } from '$lib/utils/request.svelte';
	import CheckProgress from './CheckProgress.svelte';
	import type { CheckStore } from './checkStore.svelte';
	import CheckTable from './CheckTable.svelte';
	import { parsePaste, putFile } from './desyncApi';
	import type { Found, ParseRes } from './desyncTypes';
	import Details from '$lib/components/routing/Details.svelte';
	import { errorView } from './errors';
	import FileButton from './FileButton.svelte';
	import PickRow from './PickRow.svelte';
	import { remembered } from './remembered';
	import { namesFit, overRoom, sitesOf } from './strategyInput';
	import { playable, whyNot } from './strategyNotes';
	import StrategyNotes from './StrategyNotes.svelte';
	import { partWords } from './strategyWords';

	interface Props {
		check: CheckStore;
		/** Свой способ на проверку: разбирается сразу. */
		text?: string;
		/** Включённый обход, через который проверять. */
		tunnel?: string;
		onadded: () => void;
		onclose: () => void;
	}

	let { check, text: given = '', tunnel, onadded, onclose }: Props = $props();

	const request = new Request();

	/** Без своего текста — тот, что сейчас проверен отсюда. */
	const opened = untrack(() => given || (check.check?.id === check.mine.id ? check.mine.text : ''));
	let text = $state(opened);
	/** Разобранное; номера в нём — от этого текста. */
	let parsed = $state.raw<(ParseRes & { text: string }) | null>(null);
	let marks = $state<Record<number, boolean>>({});
	let names = $state<Record<number, string>>({});
	const savedSites = remembered('check.sites', 'youtube.com');
	let sites = $state(get(savedSites));

	const found = $derived(parsed?.found ?? []);
	const chosen = $derived(found.filter((f) => playable(f) && (marks[f.n] ?? true)));
	const nameOf = (f: Found) => names[f.n] ?? f.name;
	const adding = $derived(chosen.filter((f) => f.state === 'ok'));
	const hosts = $derived(sitesOf(sites));
	const over = $derived(parsed ? overRoom(adding.length, adding.filter((f) => f.proto === 'quic').length, parsed) : 0);
	const refusal = $derived(request.error === null ? null : errorView(request.error));
	const table = $derived(check.check?.mode === 'check' && check.check.id === check.mine.id && check.mine.text === parsed?.text ? check.check : null);

	const parse = () =>
		request.run(async () => {
			const asked = text;
			const res = await parsePaste(asked);
			// Пока ждали, текст поправили: ответ не о нём.
			if (text !== asked) return;
			// Тот же текст (догрузили файл) — номера те же, выбранное остаётся.
			if (parsed?.text !== asked) {
				marks = {};
				names = {};
			}
			parsed = { ...res, text: asked };
		});

	function edit(value: string) {
		text = value;
		parsed = null;
	}

	async function upload(name: string, data: string) {
		if (await request.run(() => putFile(name, data))) await parse();
		onadded();
	}

	function start() {
		savedSites.set(sites);
		void check.begin({ tunnel, sites: hosts!, text: parsed!.text, pick: chosen.map((f) => f.n) });
	}

	async function add() {
		if (!(await check.add(adding.map((f) => ({ name: nameOf(f), text: f.text }))))) return;
		onadded();
		onclose();
	}

	onMount(() => {
		if (opened) void parse();
	});
</script>

<SideDrawer open title={m.m_firc_add_open()} width={720} onClose={onclose}>
	<Input label={m.m_firc_paste()} rows={6} value={text} oninput={edit} spellcheck={false} fullWidth />
	<div class="kv-actions">
		<Button size="md" disabled={!text.trim() || request.busy} onclick={() => void parse()}>{m.m_firc_parse()}</Button>
	</div>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}

	<CheckProgress store={check} mode="check" />

	{#if parsed}
		<p class="kv-muted" role="status">{m.m_firc_parsed({ count: found.length, free: parsed.free, quic: parsed.freeQuic })}</p>
		{#each found as f (f.n)}
			<PickRow
				label={m.m_firc_found_number({ n: f.n })}
				checked={playable(f) && (marks[f.n] ?? true)}
				disabled={!playable(f)}
				name={f.state === 'ok' ? nameOf(f) : undefined}
				words={[partWords(f.parts), f.proto === 'quic' ? 'QUIC' : ''].filter(Boolean).join(' · ')}
				oncheck={(on) => (marks[f.n] = on)}
				onname={(name) => (names[f.n] = name)}
			>
				{@const why = whyNot(f)}
				{#if why.text}<small class="why">{why.text}</small>{/if}
				<Details text={why.raw} />
				<StrategyNotes notes={f.notes} />
				{#if f.state === 'file'}
					<div><FileButton label={m.m_firc_file_upload_named({ name: f.arg ?? '' })} onfile={(_, data) => void upload(f.arg!, data)} /></div>
				{/if}
			</PickRow>
		{/each}

		<div class="sites">
			<Input label={m.m_firc_sites()} value={sites} oninput={(v) => (sites = v)} error={hosts ? undefined : m.m_firc_sites_bad()} spellcheck={false} fullWidth />
		</div>
		<div class="kv-actions">
			<Button size="md" disabled={!hosts || !chosen.length || check.running || check.pending.size > 0} onclick={start}>{m.m_firc_check_start()}</Button>
		</div>
		{#if table}<CheckTable check={table} nameOf={(n) => nameOf(found.find((f) => f.n === n)!)} />{/if}
	{/if}

	{#snippet footer()}
		{#if over}<p class="kv-muted" role="status">{m.m_firc_over_room({ count: over })}</p>{/if}
		<div class="kv-actions">
			<Button size="md" variant="primary" disabled={!adding.length || over > 0 || !namesFit(adding.map(nameOf)) || check.pending.size > 0} onclick={() => void add()}>
				{m.m_firc_add_chosen({ count: adding.length })}
			</Button>
			<Button size="md" onclick={onclose}>{m.common_cancel()}</Button>
		</div>
	{/snippet}
</SideDrawer>

<style>
	.sites {
		margin-top: 18px;
	}

	.why {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
