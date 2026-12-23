<!-- «Обзор» → Маршрутизация: AWGM Route, Sing-box, Прокси для устройств — по строке со значком. -->
<script lang="ts">
	import { Badge } from '$lib/components/ui';
	import { fircStatus, watchFircStatus } from '$lib/stores/firc';
	import { singboxStatus } from '$lib/stores/singbox';
	import { deviceProxyRuntime } from '$lib/stores/deviceproxy';
	import { m } from '$lib/i18n';

	$effect(() => watchFircStatus());

	type Row = { name: string; href: string; text: string; tone: 'ok' | 'off' | 'warn'; desc: string };

	function withVersion(desc: string, version?: string): string {
		return version ? m.overview_routing_desc_version({ desc, version }) : desc;
	}

	function withExtra(desc: string, extra?: string): string {
		return extra ? m.overview_routing_desc_extra({ desc, extra }) : desc;
	}

	const rows = $derived.by((): Row[] => {
		const f = $fircStatus;
		const sb = $singboxStatus.data;
		const dp = $deviceProxyRuntime.data;
		return [
			{
				name: 'AWGM Route',
				href: '/routing?tab=firc',
				desc: withExtra(
					withVersion(m.overview_routing_desc_firc(), f?.state === 'ready' ? f.version : undefined),
					f?.state === 'ready' && f.updateAvailable ? m.overview_routing_update() : undefined,
				),
				...(!f
					? { text: '—', tone: 'off' as const }
					: f.state !== 'ready'
						? { text: m.overview_routing_absent(), tone: 'off' as const }
						: f.running
							? { text: m.overview_routing_running(), tone: 'ok' as const }
							: { text: m.overview_routing_stopped(), tone: 'warn' as const }),
			},
			{
				name: 'Sing-box',
				href: '/routing?tab=singbox',
				desc: withVersion(m.overview_routing_desc_singbox(), sb?.installed && sb.running ? sb.version : undefined),
				...(!sb
					? { text: '—', tone: 'off' as const }
					: !sb.installed
						? { text: m.overview_routing_absent(), tone: 'off' as const }
						: sb.running
							? { text: m.overview_routing_running(), tone: 'ok' as const }
							: { text: m.overview_routing_stopped(), tone: 'warn' as const }),
			},
			{
				name: m.nav_item_deviceproxy(),
				href: '/routing?tab=fakeip&chip=inbounds',
				desc: withExtra(m.overview_routing_desc_proxy(), dp?.alive ? dp.activeTag : undefined),
				...(dp?.alive
					? { text: m.overview_routing_running(), tone: 'ok' as const }
					: { text: m.overview_routing_off(), tone: 'off' as const }),
			},
		];
	});
</script>

<div class="routing">
<ul class="rows">
	{#each rows as r (r.href)}
		<li>
			<a href={r.href}>
				<span class="head">
					<span class="name">{r.name}</span>
					<Badge state={r.tone}>{r.text}</Badge>
				</span>
				<span class="desc">{r.desc}</span>
			</a>
		</li>
	{/each}
</ul>
<a class="all" href="/routing">{m.overview_routing_all()}</a>
</div>

<style>
	.routing {
		container-type: inline-size;
	}
	.rows {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	li + li {
		border-top: 1px solid var(--color-border);
	}
	li a {
		display: grid;
		grid-template-columns: minmax(8rem, 12rem) 1fr;
		gap: 1rem;
		padding: 0.75rem 0;
		color: var(--color-text-primary);
		text-decoration: none;
	}
	.head {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 4px;
	}
	/* Строка-ссылка подчёркивает своё название, а не описание. */
	li a:hover .name,
	li a:focus-visible .name {
		color: var(--color-accent);
		text-decoration: underline;
	}
	.name {
		font-size: 1rem;
	}
	.desc {
		line-height: 1.4;
		overflow-wrap: anywhere;
	}
	@container (max-width: 560px) {
		li a {
			grid-template-columns: minmax(0, 1fr);
			gap: 0.25rem;
		}
	}
	.all {
		display: inline-block;
		margin-top: 0.5rem;
		color: var(--color-accent);
	}
</style>
