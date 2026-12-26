<!-- Вкладка «Маршрутизация» карточки туннеля: подключение и маршрут по умолчанию. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { Route, Router } from 'lucide-svelte';
	import { wan, type Tunnel, type WanEntry } from '$lib/api/tunnels';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import { Dropdown, Toggle, type DropdownOption } from '$lib/components/ui';
	import { notifyFailure } from '$lib/utils/failure';
	import { selfAndChildren, type TunnelForm } from './model';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: Tunnel;
		list: Tunnel[];
		form: TunnelForm;
	}

	let { tunnel, list, form = $bindable() }: Props = $props();

	const native = $derived(tunnel.backend === 'nativewg');

	/** `null` — список ещё не пришёл или не пришёл вовсе: выбранное не объявляем пропавшим. */
	let wans = $state<WanEntry[] | null>(null);

	onMount(async () => {
		try {
			wans = await wan();
		} catch (e) {
			notifyFailure((reason) => m.tunnel_detail_wan_load_failed({ reason }), e);
		}
	});

	const options = $derived.by(() => {
		const excluded = selfAndChildren(list, tunnel.id);
		const out: DropdownOption[] = [
			{ value: 'auto', label: m.tunnel_detail_isp_auto() },
			...(wans ?? []).map((w) => ({
				value: `iface:${w.id}`,
				label: w.up ? `${w.label} (${w.id})` : m.tunnel_detail_isp_down({ label: w.label, name: w.id }),
			})),
			...(native ? [] : list.filter((t) => !excluded.has(t.id))).map((t) => ({
				value: `tunnel:${t.id}`,
				label: t.name,
				group: m.tunnel_detail_isp_via_tunnel_group(),
			})),
		];
		// Выбранное, чего в списке нет, остаётся видимым. Место — сразу за «авто»: дальше группы.
		if (!out.some((o) => o.value === form.wan)) {
			const id = form.wan.slice(form.wan.indexOf(':') + 1);
			const name = list.find((t) => t.id === id)?.name ?? id;
			const gone = form.wan.startsWith('iface:') && wans !== null;
			out.splice(1, 0, { value: form.wan, label: gone ? m.tunnel_card_wan_gone({ name }) : name });
		}
		return out;
	});
</script>

<div class="tab-form">
	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_isp()} icon={Router} tone="orange" header />
		<p class="section-hint">{m.tunnel_detail_isp_hint()}</p>
		<Dropdown value={form.wan} {options} onchange={(v) => (form.wan = v)} fullWidth />
		{#if native}<p class="section-hint after">{m.tunnel_card_wan_nativewg()}</p>{/if}
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_default_route()} icon={Route} tone="green" header />
		<div class="setting-row toggle-inline-row">
			<div class="flex flex-col gap-1">
				<span class="font-medium">NDMS Default Route</span>
				<span class="setting-description">
					{#if native}
						{m.tunnel_card_default_route_nativewg()}
					{:else}
						{m.tunnel_detail_default_route_desc_1()} <br>
						{m.tunnel_detail_default_route_desc_2()} <br>
						{m.tunnel_detail_default_route_desc_3()}
					{/if}
				</span>
			</div>
			<Toggle
				checked={form.defaultRoute}
				onchange={(on) => (form.defaultRoute = on)}
				disabled={native}
				ariaLabel={m.tunnel_detail_section_default_route()}
			/>
		</div>
	</section>
</div>

<style>
	.tunnel-section {
		background: var(--color-settings-surface-bg);
	}

	.section-hint {
		color: var(--color-text-muted);
		font-size: 0.8125rem;
		margin: 0 0 12px 0;
	}

	.after {
		margin: 12px 0 0;
	}
</style>
