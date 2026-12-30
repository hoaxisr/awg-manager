<!-- Порты SOCKS5/HTTP прокси: интерфейс домашней сети, порт, узел и пароль. Чего `fircd` не примет, он назовёт при сохранении. -->
<script lang="ts">
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { TargetContext } from './targets';
	import { same } from './tunnelSame';
	import type { TunnelConfig, TunnelInbound } from './tunnelTypes';

	interface Props {
		inbounds: TunnelInbound[];
		nodes: { key: string; name: string }[];
		ctx: TargetContext;
		/** Остальные прокси: их порты заняты. */
		others: TunnelConfig[];
		ondone: (inbounds: TunnelInbound[] | undefined) => void;
		onclose: () => void;
	}

	let { inbounds, nodes, ctx, others, ondone, onclose }: Props = $props();

	// svelte-ignore state_referenced_locally
	let rows = $state(inbounds.map((i) => ({ ...i, port: String(i.port) })));
	let touched = $state(false);

	const change = () => (touched = true);
	const options = $derived([{ value: '*', label: m.m_firc_port_group() }, ...nodes.map((n) => ({ value: n.key, label: n.name }))]);

	const lan = $derived(ctx.interfaces.filter((i) => i.role === 'lan').map((i) => ({ value: i.id, label: i.name ?? i.ndmsName ?? i.id })));
	/** Записанный интерфейс, которого среди сетей нет, из списка не пропадает. */
	const listens = (saved: string) => (lan.some((o) => o.value === saved) ? lan : [...lan, { value: saved, label: saved }]);

	/** Свободный номер с 1080 — по всем прокси. */
	function add() {
		const taken = new Set([...rows, ...others.flatMap((t) => t.inbounds ?? [])].map((r) => Number(r.port)));
		let port = 1080;
		while (taken.has(port)) port++;
		rows.push({ listen: lan[0]?.value ?? 'br0', port: String(port), node: '*' });
		change();
	}

	const ready = $derived(rows.every((r) => r.listen.trim() && /^\d+$/.test(r.port)));

	function done() {
		const out = rows.map(({ user, password, ...r }) => ({
			...r,
			port: Number(r.port),
			...(user && { user }),
			...(password && { password }),
		}));
		if (!same(out, inbounds)) ondone(out.length ? out : undefined);
		onclose();
	}
</script>

<EditDrawer title={m.m_firc_ports()} {ready} {touched} ondone={done} {onclose}>
	<p class="kv-desc">{m.m_firc_port_help()}</p>
	{#each rows as row, i (i)}
		<fieldset>
			<legend>{m.m_firc_port_n({ n: i + 1 })}</legend>
			<Dropdown
				label={m.m_firc_port_listen()}
				value={row.listen}
				options={listens(row.listen)}
				fullWidth
				onchange={(v) => ((row.listen = v), change())}
			/>
			<Input label={m.m_firc_port_number()} inputmode="numeric" bind:value={row.port} oninput={change} fullWidth />
			<Dropdown
				label={m.m_firc_port_node()}
				value={row.node}
				{options}
				fullWidth
				onchange={(v) => ((row.node = v), change())}
			/>
			<Input label={m.m_firc_port_user()} value={row.user ?? ''} oninput={(v) => ((row.user = v), change())} autocomplete="off" fullWidth />
			<Input
				label={m.m_firc_port_password()}
				type="password"
				autocomplete="new-password"
				value={row.password ?? ''}
				oninput={(v) => ((row.password = v), change())}
				fullWidth
			/>
			<div>
				<Button variant="outline-danger" size="sm" ariaLabel={m.m_firc_port_delete({ n: i + 1 })} onclick={() => (rows.splice(i, 1), change())}>
					{m.common_delete()}
				</Button>
			</div>
		</fieldset>
	{/each}
	<div><Button size="md" disabled={rows.length >= 16} onclick={add}>{m.common_add()}</Button></div>
</EditDrawer>

<style>
	legend {
		margin-bottom: 14px;
		padding: 0;
		font-weight: 500;
	}

	fieldset {
		display: flex;
		flex-direction: column;
		gap: 14px;
		min-width: 0;
		margin: 0;
		padding: 0 0 14px;
		border: 0;
		border-bottom: 1px solid var(--color-border);
	}
</style>
