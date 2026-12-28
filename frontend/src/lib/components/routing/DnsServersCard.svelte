<!-- Серверы DNS движка: известные — галками, свои — строками. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button, Card, Checkbox, SegmentedControl } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { DNS_WAYS, hasKnown, isPlain, KNOWN, ownServers, setKnown, setWay, shownServer, wayOf, type DnsWay, type KnownWay } from './dnsServers';
	import { WAYS } from './dnsWords';
	import Notice from './Notice.svelte';

	interface Props {
		servers: string[];
		/** Чем умеет спрашивать движок. */
		ways?: readonly DnsWay[];
		/** Больше серверов движок не примет. */
		max?: number;
		/** Что не так со списком целиком. */
		error?: string;
		onchange: (servers: string[]) => void;
		/** Свой сервер, место в `servers`; `null` — новый. */
		onopen: (index: number | null) => void;
		/** Остальные настройки DNS. */
		children?: Snippet;
	}

	let { servers, ways = DNS_WAYS, max = Infinity, error, onchange, onopen, children }: Props = $props();

	const TILES: Record<keyof typeof KNOWN, { name: () => string; about?: () => string }> = {
		cloudflare: { name: () => 'Cloudflare' },
		google: { name: () => 'Google' },
		quad9: { name: () => 'Quad9', about: m.dns_quad9 },
		adguard: { name: () => 'AdGuard', about: m.dns_adguard },
		yandex: { name: m.dns_yandex },
	};
	const tiles = Object.entries(TILES) as [keyof typeof KNOWN, (typeof TILES)[keyof typeof KNOWN]][];

	const id = $props.id();
	/** Выбранное, пока спрашивать известные не о чем: в списке их ещё нет. */
	let picked = $state<KnownWay>('https');
	const way = $derived(wayOf(servers) ?? picked);
	const own = $derived(ownServers(servers));
	const full = $derived(servers.length >= max);
	const KNOWN_WAYS = ['https', 'tls'] as const;

	function ask(next: KnownWay) {
		picked = next;
		// Своих это не касается: без известных в черновике нечего и менять.
		if (wayOf(servers)) onchange(setWay(servers, next));
	}
</script>

<Card>
	<h2 class="kv-title">{m.dns_servers()}</h2>
	<p class="kv-desc">{m.dns_desc()}</p>

	<div class="way">
		<span id="{id}-way">{m.dns_way()}</span>
		<SegmentedControl
			value={way}
			options={KNOWN_WAYS.filter((w) => ways.includes(w)).map((value) => ({ value, label: WAYS[value]() }))}
			ariaLabel={m.dns_way()}
			onchange={ask}
		/>
	</div>
	<p class="hint">{m.dns_way_hint()}</p>

	<div class="known" role="group" aria-label={m.dns_servers()} aria-describedby="{id}-enough{error ? ` ${id}-error` : ''}">
		{#each tiles as [key, { name, about }] (key)}
			{#snippet note()}{[KNOWN[key], about?.()].filter(Boolean).join(' · ')}{/snippet}
			{@const checked = hasKnown(servers, way, KNOWN[key])}
			<div class="tile">
				<Checkbox
					label={name()}
					{note}
					{checked}
					disabled={full && !checked}
					onchange={(on) => {
						picked = way;
						onchange(setKnown(servers, way, KNOWN[key], on));
					}}
				/>
			</div>
		{/each}
	</div>
	<p class="hint" id="{id}-enough">{m.dns_enough()}</p>
	{#if error}<p class="bad" id="{id}-error">{error}</p>{/if}

	<div id="rows-dns">
		<h3>{m.dns_own()}</h3>
		{#each own as { index, server } (index)}
			{@const shown = shownServer(server)}
			<div data-row>
				<div class="kv-row">
					<Button variant="link" onclick={() => onopen(index)}>{shown.address}</Button>
					<span class="kv-value">{WAYS[shown.way]()}</span>
				</div>
				{#if isPlain(shown.way)}<Notice tone="warn">{m.dns_plain()}</Notice>{/if}
			</div>
		{/each}
		{#if full}<p class="hint">{m.dns_max({ max })}</p>{/if}
		<div class="kv-actions" data-add><Button size="md" disabled={full} onclick={() => onopen(null)}>{m.dns_own_add()}</Button></div>
	</div>
	{@render children?.()}
</Card>

<style>
	.way {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px 12px;
		margin-top: 12px;
		font-size: 14px;
	}

	.hint,
	.bad {
		margin: 6px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.bad {
		color: var(--color-error);
	}

	.known {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(200px, 100%), 1fr));
		gap: 8px;
		margin-top: 14px;
	}

	.tile {
		display: flex;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
	}

	.tile:has(:global(:checked)) {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	/* Нажимается вся плитка, а не только подпись. */
	.tile > :global(label) {
		flex: 1;
		padding: 8px 12px;
	}

	h3 {
		margin: 18px 0 4px;
		font-size: 15px;
		font-weight: 500;
	}

	.kv-row :global(.kv-link) {
		text-align: left;
		overflow-wrap: anywhere;
	}
</style>
