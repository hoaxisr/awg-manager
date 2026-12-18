<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button } from '$lib/components/ui';
	import WarpObfuscationDrawer from '../drawers/WarpObfuscationDrawer.svelte';
	import type { FindJunkForm } from '../WarpFindJunkPanel.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import {
		LIMITS,
		awgVersionBadge,
		signatureProfileLabel,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	let drawer = $state<'params' | 'findjunk' | null>(null);

	// Поля подбора живут здесь, а не в окне: окно размонтируется при закрытии,
	// а параметры запуска и выбранную попытку нужно сохранить до следующего открытия.
	let junkForm = $state<FindJunkForm>({
		profile: 'random',
		hostPreset: 'default',
		domains: '',
		maxAttempts: LIMITS.findJunkAttempts.def,
		thresholdPct: LIMITS.findJunkThreshold.def,
		selectedAttempt: null,
	});

	const ws = $derived(st.ws);
	const awg = $derived(ws?.config.awg ?? null);
	const findJunk = $derived(ws?.findJunk ?? null);

	// Не $state: хранит предыдущий runId для сброса выбора только при новом запуске.
	let lastRunId = 0;
	$effect(() => {
		const rid = findJunk?.runId ?? 0;
		if (rid !== lastRunId) {
			lastRunId = rid;
			junkForm.selectedAttempt = null;
		}
	});

	const hasDomain = $derived(awg?.signatureProfile !== 'custom' && awg?.signatureProfile !== 'none');
	const version = $derived(awgVersionBadge(awg));
	const padding = $derived((awg?.contentPadding ?? '').trim());
</script>

{#if awg}
	<section class="kv-section">
		<h2 class="kv-title">{m.freevpn_obf_title()}</h2>
		<p class="kv-desc">{m.freevpn_obf_desc()}</p>

		<div class="kv-row">
			<span class="kv-label">{m.freevpn_obf_row_signature()}</span>
			<span class="kv-value">
				<span>{signatureProfileLabel(awg.signatureProfile)}</span>
				{#if awg.generatedDomain && hasDomain}
					<span class="kv-muted">· {awg.generatedDomain}</span>
				{/if}
				{#if version}<Badge variant="info" size="xs">{version}</Badge>{/if}
				{#if findJunk?.running}
					<span class="kv-muted">
						· {m.freevpn_obf_progress({
							n: Math.max(1, findJunk.attempt),
							max: findJunk.maxAttempts || LIMITS.findJunkAttempts.def,
						})}
					</span>
				{/if}
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_obf_row_junk()}</span>
			<span class="kv-value kv-mono">Jc {awg.jc} · {awg.jmin}–{awg.jmax}</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_obf_row_awg30()}</span>
			<span class="kv-value">
				{awg.timingJitter ? m.freevpn_obf_timers_on() : m.freevpn_obf_timers_off()}
				<span class="kv-muted">
					· {padding ? `pad ${padding}` : m.freevpn_obf_padding_off()}
				</span>
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_obf_row_awg31()}</span>
			<span class="kv-value">
				{awg.disableCookies ? m.freevpn_obf_cookies_off() : m.freevpn_obf_cookies_on()}
				<span class="kv-muted">
					· {awg.randomTrailers ? m.freevpn_obf_trailers_on() : m.freevpn_obf_trailers_off()}
				</span>
			</span>
		</div>

		<div class="kv-actions">
			<Button onclick={() => (drawer = findJunk?.running ? 'findjunk' : 'params')}>{m.freevpn_obf_configure()}</Button>
			<Button onclick={() => (drawer = 'findjunk')}>{m.freevpn_obf_find()}</Button>
		</div>
	</section>

	{#if drawer}
		<WarpObfuscationDrawer {st} initialTab={drawer} bind:junkForm onclose={() => (drawer = null)} />
	{/if}
{/if}
