<!-- Свой сервер DNS: чем спрашивать и адрес. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { DNS_WAYS, isPlain, readServer, shownServer, type DnsWay } from './dnsServers';
	import { SERVER_PROBLEMS, WAYS } from './dnsWords';
	import EditDrawer from './EditDrawer.svelte';

	interface Props {
		/** Место в `servers`; `null` — новый. */
		index: number | null;
		servers: string[];
		/** Чем умеет спрашивать движок. */
		ways?: readonly DnsWay[];
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		touched?: boolean;
		ondone: (server: string) => void;
		onclose: () => void;
		ondelete: () => void;
	}

	let { index, servers, ways = DNS_WAYS, busy = false, touched = $bindable(false), ondone, onclose, ondelete }: Props = $props();

	const from = untrack(() => (index === null ? null : servers[index]));
	const start = from === null ? { way: 'https' as const, address: '' } : shownServer(from);
	let chosen = $state<DnsWay>(start.way);
	let text = $state(start.address);
	/** Из адреса уже ушли: в недописанном ошибку не ищем. */
	let left = $state(false);

	const typed = $derived(chosen !== start.way || text !== start.address);
	const read = $derived(readServer(chosen, text, ways));
	// Нетронутое — как было: такого адреса окно могло и не принять бы.
	const server = $derived(from !== null && !typed ? from : read.server);
	const known = $derived(server !== null && servers.some((s, i) => i !== index && s === server));

	const error = $derived.by(() => {
		if (known) return m.dns_known();
		// О чужом начале и IPv6 видно сразу: дописывать там нечего.
		const { problem } = read;
		return typed && problem && (left || problem !== 'address') ? SERVER_PROBLEMS[problem]() : undefined;
	});
	$effect(() => {
		touched = typed;
	});

	/** Способ выбран руками: начало, введённое с адресом, больше не нужно. */
	function pick(way: DnsWay) {
		chosen = way;
		text = text.replace(/^\s*[a-z][a-z0-9+.-]*:\/\//i, '');
	}
</script>

<EditDrawer
	title={from === null ? m.dns_new() : m.dns_own_title()}
	ready={!busy && server !== null && !known}
	touched={typed}
	ondone={() => server !== null && ondone(server)}
	{onclose}
	ondelete={from !== null && !busy ? ondelete : undefined}
>
	<Dropdown
		label={m.dns_way()}
		value={read.way}
		options={ways.map((value) => ({ value, label: WAYS[value]() }))}
		hint={isPlain(read.way) ? m.dns_plain() : undefined}
		onchange={pick}
		fullWidth
	/>
	<Input
		label={m.common_address()}
		hint={read.named ? m.dns_named() : m.dns_address_hint()}
		{error}
		value={text}
		autofocus={from === null}
		spellcheck={false}
		oninput={(v) => (text = v)}
		onblur={() => (left = true)}
		fullWidth
	/>
</EditDrawer>
