<!-- Вкладка «Проверка» карточки туннеля: настройки проверки связи. -->
<script lang="ts">
	import { Dropdown, Input, Toggle } from '$lib/components/ui';
	import type { CheckMethod } from '$lib/api/tunnels';
	import { numberOf, type TunnelForm, type TunnelFormErrors } from './model';
	import { m } from '$lib/i18n';

	interface Props {
		form: TunnelForm;
		errors: TunnelFormErrors;
		/** Адрес, по которому проверка идёт на деле. */
		target: string;
	}

	let { form = $bindable(), errors, target }: Props = $props();

	const methods = $derived([
		{ value: 'http' as CheckMethod, label: m.tunnel_card_check_http() },
		{ value: 'warp' as CheckMethod, label: m.tunnel_card_check_warp() },
	]);
	const err = (field: string) => errors[field]?.join(', ');
</script>

<div class="tab-form">
	<section class="kv-section">
		<h2 class="kv-title">{m.tunnel_card_check_section()}</h2>
		<div class="kv-fields">
			<Toggle checked={form.checkEnabled} onchange={(on) => (form.checkEnabled = on)} label={m.tunnel_card_check_enabled()} help={m.tunnel_card_check_enabled_help()} spinner="none" />
			<Dropdown
				label={m.tunnel_card_check_method()}
				value={form.checkMethod}
				options={methods}
				onchange={(v) => {
					form.checkMethod = v;
					// Адрес у WARP постоянный: заданный ядро отвергает.
					if (v === 'warp') form.checkTarget = '';
				}}
				hint={form.checkMethod === 'warp' ? m.tunnel_card_check_warp_only() : undefined}
				fullWidth
			/>
			{#if form.checkMethod === 'http'}
				<Input id="check-target" label={m.tunnel_card_check_target()} help={m.tunnel_card_check_target_help()} hint={form.checkTarget.trim() ? m.tunnel_card_check_target_hint({ target }) : m.tunnel_card_check_target_common({ target })} error={err('checkTarget')} fullWidth bind:value={form.checkTarget} />
			{:else}
				<Input id="check-colos" label={m.tunnel_card_check_colos()} hint={m.tunnel_card_check_colos_hint()} error={err('excludeColos')} fullWidth bind:value={form.excludeColos} />
			{/if}
			<Input id="check-interval" type="number" label={m.tunnel_card_check_interval()} error={err('checkInterval')} fullWidth value={String(form.checkInterval ?? '')} oninput={(v) => (form.checkInterval = numberOf(v))} />
			<Input id="check-threshold" type="number" label={m.tunnel_card_check_threshold()} help={m.tunnel_card_check_threshold_help()} error={err('checkThreshold')} fullWidth value={String(form.checkThreshold ?? '')} oninput={(v) => (form.checkThreshold = numberOf(v))} />
		</div>
	</section>
</div>
