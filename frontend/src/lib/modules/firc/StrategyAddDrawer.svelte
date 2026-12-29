<!-- Свой способ текстом: разобрать вставленное, проверить на сайтах и сохранить годное. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Input, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Request } from '$lib/utils/request.svelte';
	import CheckProgress from './CheckProgress.svelte';
	import { CheckStore } from './checkStore.svelte';
	import CheckTable from './CheckTable.svelte';
	import { parsePaste, putFile } from './desyncApi';
	import type { Found, ParseRes } from './desyncTypes';
	import Details from '$lib/components/routing/Details.svelte';
	import { errorView } from './errors';
	import FileButton from './FileButton.svelte';
	import PickRow from './PickRow.svelte';
	import { namesFit, sitesOf } from './strategyInput';
	import { playable, whyNot } from './strategyNotes';
	import StrategyNotes from './StrategyNotes.svelte';
	import { partWords } from './strategyWords';

	interface Props {
		/** Свой способ на проверку: разбирается сразу. */
		text?: string;
		/** Включённый обход, через который проверять. */
		tunnel?: string;
		onadded: () => void;
		onclose: () => void;
	}

	let { text: given = '', tunnel, onadded, onclose }: Props = $props();

	const check = new CheckStore();
	const request = new Request();

	let text = $state(untrack(() => given));
	/** Разобранное; номера в нём — от этого текста. */
	let parsed = $state.raw<(ParseRes & { text: string }) | null>(null);
	let marks = $state<Record<number, boolean>>({});
	let names = $state<Record<number, string>>({});
	let sites = $state('youtube.com');
	/** Текст запущенной отсюда проверки. */
	let checked = $state('');

	const found = $derived(parsed?.found ?? []);
	const chosen = $derived(found.filter((f) => playable(f) && (marks[f.n] ?? true)));
	const nameOf = (f: Found) => names[f.n] ?? f.name;
	const adding = $derived(chosen.filter((f) => f.state === 'ok'));
	const hosts = $derived(sitesOf(sites));
	const refusal = $derived(request.error === null ? null : errorView(request.error));
	const table = $derived(check.check?.mode === 'check' && check.check.id === check.mine && checked === parsed?.text ? check.check : null);

	const parse = () =>
		request.run(async () => {
			const asked = text;
			parsed = { ...(await parsePaste(asked)), text: asked };
			marks = {};
			names = {};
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
		checked = parsed!.text;
		void check.begin({ tunnel, sites: hosts!, text: checked, pick: chosen.map((f) => f.n) });
	}

	async function add() {
		if (!(await check.add(adding.map((f) => ({ name: nameOf(f), text: f.text }))))) return;
		onadded();
		onclose();
	}

	onMount(() => {
		if (given) void parse();
		return check.start();
	});
</script>

<SideDrawer open title={m.m_firc_add_open()} width={720} onClose={onclose}>
	<Input label={m.m_firc_paste()} rows={6} value={text} oninput={edit} spellcheck={false} fullWidth />
	<div class="kv-actions">
		<Button size="md" disabled={!text.trim() || request.busy} onclick={() => void parse()}>{m.m_firc_parse()}</Button>
	</div>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}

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
		<CheckProgress store={check} mode="check" />
		{#if table}<CheckTable check={table} nameOf={(n) => nameOf(found.find((f) => f.n === n)!)} />{/if}
	{/if}

	{#snippet footer()}
		<div class="kv-actions">
			<Button size="md" variant="primary" disabled={!adding.length || !namesFit(adding.map(nameOf)) || check.pending.size > 0} onclick={() => void add()}>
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
