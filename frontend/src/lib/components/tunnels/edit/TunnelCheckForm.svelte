<!-- Настройки проверки связи: вкладка карточки туннеля ядра и карточка туннеля компонента. -->
<script lang="ts" generics="F extends CheckFormFields">
	import { Dropdown, Input, Toggle } from '$lib/components/ui';
	import type { CheckMethod } from '$lib/api/tunnels';
	import { numberOf, type CheckFormFields } from './checkFields';
	import { m } from '$lib/i18n';

	interface Props {
		form: F;
		errors: Partial<Record<string, string[]>>;
		/** Адрес, по которому проверка идёт на деле; `''` — он от другого способа (у ping это не ссылка). */
		target: string;
	}

	let { form = $bindable(), errors, target }: Props = $props();

	// Нет `checkHold` — туннель компонента: подключением управляет он, ядро его не лечит.
	const guest = $derived(form.checkHold === undefined);
	const enabledHelp = $derived(
		guest ? m.tunnels_module_check_help() : form.checkMethod === 'icmp' ? m.tunnel_card_check_enabled_help_ping() : m.tunnel_card_check_enabled_help(),
	);
	const methods = $derived([
		{ value: 'http' as CheckMethod, label: m.tunnel_card_check_http() },
		{ value: 'warp' as CheckMethod, label: m.tunnel_card_check_warp() },
		{ value: 'icmp' as CheckMethod, label: m.tunnel_card_check_icmp() },
	]);
	const err = (field: string) => errors[field]?.join(', ');
	const targetHint = $derived.by(() => {
		if (form.checkMethod === 'icmp') return m.tunnel_card_check_ping_target_hint();
		if (!target) return undefined;
		return form.checkTarget.trim() ? m.tunnel_card_check_target_hint({ target }) : m.tunnel_card_check_target_common({ target });
	});
</script>

<div class="tab-form">
	<section class="kv-section">
		<h2 class="kv-title">{m.tunnel_card_check_section()}</h2>
		<div class="kv-fields">
			<Toggle checked={form.checkEnabled} onchange={(on) => (form.checkEnabled = on)} label={m.tunnel_card_check_enabled()} help={enabledHelp} spinner="none" />
			<Dropdown
				label={m.tunnel_card_check_method()}
				value={form.checkMethod}
				options={methods}
				onchange={(v) => {
					// Адрес одного способа другому не годится: URL, узел, у WARP — постоянный.
					if (v !== form.checkMethod) form.checkTarget = '';
					form.checkMethod = v;
				}}
				hint={form.checkMethod === 'warp' ? m.tunnel_card_check_warp_only() : undefined}
				fullWidth
			/>
			{#if form.checkMethod !== 'warp'}
				<Input id="check-target" label={m.tunnel_card_check_target()} help={form.checkMethod === 'http' ? m.tunnel_card_check_target_help() : undefined} hint={targetHint} error={err('checkTarget')} fullWidth bind:value={form.checkTarget} />
			{:else}
				<Input id="check-colos" label={m.tunnel_card_check_colos()} hint={m.tunnel_card_check_colos_hint()} error={err('excludeColos')} fullWidth bind:value={form.excludeColos} />
			{/if}
			<Input id="check-interval" type="number" label={m.tunnel_card_check_interval()} error={err('checkInterval')} fullWidth value={String(form.checkInterval ?? '')} oninput={(v) => (form.checkInterval = numberOf(v))} />
			<Input id="check-threshold" type="number" label={m.tunnel_card_check_threshold()} help={guest ? m.tunnels_module_check_threshold_help() : m.tunnel_card_check_threshold_help()} error={err('checkThreshold')} fullWidth value={String(form.checkThreshold ?? '')} oninput={(v) => (form.checkThreshold = numberOf(v))} />
			{#if !guest}
				<Toggle checked={form.checkHold ?? false} onchange={(on) => (form.checkHold = on)} label={m.tunnel_card_check_hold()} hint={m.tunnel_card_check_hold_hint()} disabled={!form.checkEnabled} spinner="none" />
			{/if}
		</div>
	</section>
</div>
