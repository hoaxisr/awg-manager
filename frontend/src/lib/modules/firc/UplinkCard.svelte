<!-- «Как идти к серверам» и порты SOCKS5/HTTP: по каждому — открыт ли он сейчас. -->
<script lang="ts">
	import { UplinkCard } from '$lib/components/routing/proxy';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { portLines } from './portLines';
	import type { TargetContext } from './targets';
	import type { TunnelConfig, TunnelLive } from './tunnelTypes';
	import { parseUplink, uplinkOptions, uplinkValue } from './uplinkChoice';

	interface Props {
		tunnel: TunnelConfig;
		/** Записанное: о неписаном порте туннель ничего не знает. */
		saved: TunnelConfig;
		live: TunnelLive | undefined;
		tunnels: TunnelConfig[];
		ctx: TargetContext;
		readonly?: boolean;
		problem?: string;
		onedit: (change: Partial<TunnelConfig>) => void;
		onports: () => void;
	}

	let { tunnel, saved, live, tunnels, ctx, readonly = false, problem, onedit, onports }: Props = $props();

	const ports = $derived(portLines(tunnel.inbounds ?? [], saved, live));
</script>

<UplinkCard
	title={m.m_proxy_uplink()}
	help={m.m_firc_uplink_help()}
	value={uplinkValue(tunnel.uplink)}
	options={uplinkOptions(tunnel, tunnels, ctx)}
	{readonly}
	{problem}
	onchange={(v) => onedit({ uplink: parseUplink(v) })}
>
		{#each ports as line (line.port)}
			<p class="kv-muted">{m.m_firc_port_state({ port: line.port, state: line.text })}{#if line.why}<small>{line.why}</small>{/if}</p>
		{:else}
			<p class="kv-muted">{m.m_firc_ports_none()}</p>
		{/each}
		{#if !readonly}<div><Button variant="link" onclick={onports}>{m.m_firc_ports()}</Button></div>{/if}
</UplinkCard>

<style>
	p {
		margin: 0;
	}

	small {
		display: block;
	}
</style>
