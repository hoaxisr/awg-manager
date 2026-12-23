<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, Card } from '$lib/components/ui';
	import type { FreeVpnWarpState } from '../state.svelte';
	import { awgVersionBadge, signatureProfileLabel } from '../warpForms';
	import WarpObfuscationEditor from './WarpObfuscationEditor.svelte';

	interface Props {
		st: FreeVpnWarpState;
	}

	let { st }: Props = $props();

	let editing = $state(false);

	const awg = $derived(st.data?.config.awg ?? null);
	const version = $derived(awgVersionBadge(awg));
	const padding = $derived((awg?.contentPadding ?? '').trim());
</script>

{#if awg}
	<Card>
		<section class="kv-section">
			<h2 class="kv-title">{m.freevpn_obf_title()}</h2>
			<p class="kv-desc">{m.m_freevpn_obf_desc()}</p>

			<div class="kv-row">
				<span class="kv-label">{m.freevpn_obf_row_signature()}</span>
				<span class="kv-value">
					<span>{signatureProfileLabel(awg.signatureProfile)}</span>
					{#if version}<Badge variant="info" size="xs">{version}</Badge>{/if}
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
				<Button onclick={() => (editing = true)}>{m.freevpn_obf_configure()}</Button>
			</div>
		</section>
	</Card>

	{#if editing}
		<WarpObfuscationEditor {st} onclose={() => (editing = false)} />
	{/if}
{/if}
