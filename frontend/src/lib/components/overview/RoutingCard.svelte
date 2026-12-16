<!-- «Обзор» → Маршрутизация: AWGM Route, Sing-box, Прокси для устройств — по строке со значком. -->
<script lang="ts">
	import { StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { fircStatus, watchFircStatus } from '$lib/stores/firc';
	import { singboxStatus } from '$lib/stores/singbox';
	import { deviceProxyRuntime } from '$lib/stores/deviceproxy';
	import { m } from '$lib/i18n';

	$effect(() => watchFircStatus());

	type Row = { name: string; href: string; text: string; dot: StatusDotVariant };

	function working(version?: string): string {
		return version ? m.overview_routing_running_v({ version }) : m.overview_routing_running();
	}

	const rows = $derived.by((): Row[] => {
		const f = $fircStatus;
		const sb = $singboxStatus.data;
		const dp = $deviceProxyRuntime.data;
		return [
			{
				name: 'AWGM Route',
				href: '/routing?tab=firc',
				...(!f
					? { text: '—', dot: 'muted' as const }
					: f.state !== 'ready'
						? { text: m.overview_routing_absent(), dot: 'muted' as const }
						: f.running
							? { text: working(f.version) + (f.updateAvailable ? ` · ${m.overview_routing_update()}` : ''), dot: 'success' as const }
							: { text: m.overview_routing_stopped(), dot: 'warning' as const }),
			},
			{
				name: 'Sing-box',
				href: '/routing?tab=singbox',
				...(!sb
					? { text: '—', dot: 'muted' as const }
					: !sb.installed
						? { text: m.overview_routing_absent(), dot: 'muted' as const }
						: sb.running
							? { text: working(sb.version), dot: 'success' as const }
							: { text: m.overview_routing_stopped(), dot: 'warning' as const }),
			},
			{
				name: m.nav_item_deviceproxy(),
				href: '/routing?tab=fakeip&chip=inbounds',
				...(dp?.alive
					? { text: m.overview_routing_running_tag({ tag: dp.activeTag }), dot: 'success' as const }
					: { text: m.overview_routing_off(), dot: 'muted' as const }),
			},
		];
	});
</script>

<ul class="rows">
	{#each rows as r (r.href)}
		<li>
			<a href={r.href}>
				<StatusDot variant={r.dot} />
				<span class="name">{r.name}</span>
				<span class="state">{r.text}</span>
			</a>
		</li>
	{/each}
</ul>

<style>
	.rows {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	a {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		padding: 0.625rem 0;
		border-bottom: 1px solid var(--color-border);
		color: var(--color-text-primary);
		text-decoration: none;
	}
	a:hover .name {
		color: var(--color-accent);
	}
	.name {
		flex: 1;
	}
	.state {
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
</style>
