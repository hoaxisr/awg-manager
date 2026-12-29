<!-- Источник узлов прокси FIRC: адрес или ссылка, а у подписки — имя, заголовки, через что и как часто качать,
отбор узлов по имени и предпросмотр того, что получится. -->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { SourceDrawer, type SourceKind } from '$lib/components/routing/proxy';
	import MoveButtons, { focusMoved } from '$lib/components/routing/MoveButtons.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { errorView } from './errors';
	import { HEADER_PRESETS, headersOf, headersText } from '$lib/utils/headerText';
	import { skipOf } from './nodeWhy';
	import type { TargetContext } from './targets';
	import { isLink, linesOf, sourcesOf } from './tunnelEdit';
	import { same } from './tunnelSame';
	import { nodeName, sourceProblem } from './tunnelSources';
	import { defaultHeaders, previewTunnel } from './tunnelsApi';
	import type { PreviewRow, TunnelConfig, TunnelPreview, TunnelSource } from './tunnelTypes';
	import { fetchViaOptions } from './uplinkChoice';

	interface Props {
		tunnel: TunnelConfig;
		/** `null` — новый. */
		index: number | null;
		tunnels: TunnelConfig[];
		ctx: TargetContext;
		onedit: (change: Partial<TunnelConfig>) => void;
		onclose: () => void;
	}

	let { tunnel, index, tunnels, ctx, onedit, onclose }: Props = $props();

	// svelte-ignore state_referenced_locally
	const saved = index === null ? null : (tunnel.sources?.[index] ?? null);
	const sources = () => tunnel.sources ?? [];
	/** Где правленый источник сейчас: по `id`, а не по месту — список мог измениться, пока окно открыто. */
	const at = () => (saved ? sources().findIndex((s) => (saved.id ? s.id === saved.id : same(s, saved))) : -1);
	const others = () => sources().filter((_, i) => i !== at());

	let name = $state(saved?.name ?? '');
	let headers = $state(headersText(saved?.headers));
	let fetchVia = $state(saved?.fetchVia ?? '');
	let hours = $state(String((saved?.interval ?? 21600) / 3600));
	// svelte-ignore state_referenced_locally
	let filter = $state(tunnel.filter ?? '');
	// svelte-ignore state_referenced_locally
	let filterNot = $state(tunnel.filterNot ?? '');
	// svelte-ignore state_referenced_locally
	let order = $state.raw(tunnel.order);
	// В черновик идёт только тронутое.
	let sourceTouched = false;
	let moved = false;
	// svelte-ignore state_referenced_locally
	const opened = { filter, filterNot };
	let touched = $state(false);
	let preview = $state.raw<PreviewRow[] | null>(null);
	/** Подписку ещё не качали: `fircd` показывает только скачанное. */
	let unfetched = $state(false);
	let standard = $state.raw<{ name: string; value: string }[]>([]);
	let list = $state<HTMLOListElement>();
	/** Узел, который туннель не возьмёт: исключён, непригоден или сверх предела. */
	const unused = (r: PreviewRow) => !!(r.excluded || r.skipReason || r.overCap);
	// Без них поле заголовков остаётся с подсказкой.
	onMount(() => void defaultHeaders().then((v) => (standard = v ?? []), () => {}));
	let failed = $state.raw<unknown>(null);
	let looking = $state(false);

	const change = () => (touched = true);
	const changeSource = () => ((sourceTouched = true), change());
	const refusal = $derived(failed === null ? null : errorView(failed));

	/** Что получится из введённого. */
	function built(kind: SourceKind, value: string): TunnelSource[] {
		const made = saved
			? [{ ...saved, ...(kind === 'subscription' ? { url: value.trim() } : { link: value.trim() }) }]
			: sourcesOf(kind, value, others());
		if (kind !== 'subscription') return made;
		const [first] = made;
		const own = headersOf(headers) ?? {};
		return [
			{
				...first,
				name: name.trim() || first.name,
				interval: /^\d+(\.\d+)?$/.test(hours.trim()) ? Math.round(Number(hours) * 3600) : (hours as unknown as number),
				fetchVia: fetchVia || undefined,
				headers: Object.keys(own).length ? own : undefined,
			},
		];
	}

	function patchOf(kind: SourceKind, value: string): Partial<TunnelConfig> {
		const out: Partial<TunnelConfig> = {};
		if (!saved || sourceTouched || value.trim() !== (saved.url ?? saved.link ?? '')) {
			const made = built(kind, value);
			const i = at();
			// Правленый пропал — дописываем: черновик покажет расхождение и спросит.
			out.sources = i < 0 ? [...sources(), ...made] : sources().flatMap((s, n) => (n === i ? made : [s]));
		}
		if (filter !== opened.filter) out.filter = filter.trim() || undefined;
		if (filterNot !== opened.filterNot) out.filterNot = filterNot.trim() || undefined;
		if (moved) out.order = order;
		return out;
	}

	function check(kind: SourceKind, value: string): string | null {
		// У сохранённой ссылки поле — одна ссылка.
		if (kind === 'links') return (saved ? isLink(value.trim()) : linesOf(value).every(isLink)) ? null : m.m_firc_proxy_bad_link();
		if (headersOf(headers) === null) return m.m_firc_headers_bad();
		const [made] = built(kind, value);
		return sourceProblem(made, others());
	}

	async function look(kind: SourceKind, value: string) {
		looking = true;
		failed = null;
		unfetched = false;
		try {
			const draft = { ...tunnel, ...patchOf(kind, value) };
			const got: TunnelPreview = await previewTunnel(draft);
			preview = got.nodes;
			const mine = kind === 'subscription' ? built(kind, value)[0].name : undefined;
			unfetched = got.subscriptions?.find((s) => s.name === mine)?.cached === false;
		} catch (e) {
			failed = e;
			preview = null;
		}
		looking = false;
	}

	/** `fircd` держит порядок не длиннее 1024 ключей. */
	const MAX_ORDER = 1024;

	async function move(i: number, by: -1 | 1) {
		const keys = preview!.map((r) => r.key);
		[keys[i], keys[i + by]] = [keys[i + by], keys[i]];
		preview = keys.map((k) => preview!.find((r) => r.key === k)!);
		order = keys.slice(0, MAX_ORDER);
		moved = true;
		change();
		await tick();
		focusMoved(list?.children[i + by], by);
	}

	const source = saved && {
		kind: saved.kind === 'link' ? ('links' as const) : ('subscription' as const),
		value: saved.url ?? saved.link ?? '',
	};
</script>

<SourceDrawer
	title={saved ? m.m_proxy_edit() : m.m_proxy_source_add()}
	{source}
	{touched}
	{check}
	ondone={(kind, value) => (onedit(patchOf(kind, value)), onclose())}
	{onclose}
>
	{#snippet extra(kind: SourceKind, value: string)}
		{#if kind === 'subscription'}
			<Input label={m.m_firc_source_name()} bind:value={name} oninput={changeSource} fullWidth />
			<Dropdown
				label={m.m_firc_fetch_via()}
				value={fetchVia}
				options={fetchViaOptions(fetchVia, tunnels.filter((t) => t.id !== tunnel.id), ctx)}
				fullWidth
				onchange={(v) => ((fetchVia = v), changeSource())}
			/>
			<Input label={m.m_firc_source_hours()} inputmode="numeric" bind:value={hours} oninput={changeSource} fullWidth />
			<Input label={m.m_firc_headers()} hint={m.m_firc_headers_hint()} rows={3} spellcheck={false} bind:value={headers} oninput={changeSource} fullWidth />
			{#if standard.length}
				<p class="kv-muted standard">{m.m_firc_headers_default()} {#each standard as h (h.name)}<span>{h.name}: {h.value}</span>{/each}</p>
			{/if}
			<div class="presets">
				{#each HEADER_PRESETS as preset (preset.label)}
					<Button variant="link" onclick={() => ((headers = headersText(preset.headers(Math.floor(Date.now() / 1000)))), changeSource())}>
						{preset.label}
					</Button>
				{/each}
			</div>
		{/if}
		<Input label={m.m_firc_filter()} hint={m.m_firc_filter_hint()} spellcheck={false} bind:value={filter} oninput={change} fullWidth />
		<Input label={m.m_firc_filter_not()} spellcheck={false} bind:value={filterNot} oninput={change} fullWidth />
		<div><Button size="md" loading={looking} disabled={!value.trim()} onclick={() => void look(kind, value)}>{m.m_firc_preview()}</Button></div>
		{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
		{#if preview}
			{#if unfetched}<p class="kv-muted">{m.m_firc_preview_unfetched()}</p>{/if}
			{#if preview.length || !unfetched}
				<p class="kv-muted">{m.m_firc_preview_count({ count: preview.filter((r) => !unused(r)).length, total: preview.length })}</p>
			{/if}
			<ol bind:this={list}>
				{#each preview as row, i (row.key)}
					{@const skip = row.overCap ? skipOf('over the 256-node limit') : row.skipReason ? skipOf(row.skipReason) : null}
					<li class:off={unused(row)}>
						<span>
							{nodeName(row, tunnel.sources)}{skip ? ` — ${skip.why}` : ''}
							{#if skip?.whyMore}<small>{skip.whyMore}</small>{/if}
						</span>
						<MoveButtons
							up={m.m_firc_node_up({ name: nodeName(row, tunnel.sources) })}
							down={m.m_firc_node_down({ name: nodeName(row, tunnel.sources) })}
							first={i === 0}
							last={i === preview.length - 1}
							onmove={(by) => move(i, by)}
						/>
					</li>
				{/each}
			</ol>
		{/if}
	{/snippet}
</SourceDrawer>

<style>
	.presets {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 14px;
	}

	.standard {
		margin: 0;
		overflow-wrap: anywhere;
	}

	.standard span {
		display: block;
	}

	ol {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 4px 0;
		border-top: 1px solid var(--color-border);
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 13px;
	}

	li.off span {
		color: var(--color-text-muted);
	}
</style>
