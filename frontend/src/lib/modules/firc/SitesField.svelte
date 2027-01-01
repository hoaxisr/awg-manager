<!-- Поле «на каких сайтах проверить»: набранное помнится между окнами. -->
<script module lang="ts">
	import { get } from 'svelte/store';
	import { remembered } from './remembered';
	import { sitesOf } from './strategyInput';

	export class Sites {
		#saved = remembered('check.sites', 'youtube.com');
		text = $state(get(this.#saved));
		/** `null` — набранное не годится. */
		hosts = $derived(sitesOf(this.text));
		save = () => this.#saved.set(this.text);
	}
</script>

<script lang="ts">
	import { Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	let { sites }: { sites: Sites } = $props();
</script>

<Input label={m.m_firc_sites()} value={sites.text} oninput={(v) => (sites.text = v)} error={sites.hosts ? undefined : m.m_firc_sites_bad()} spellcheck={false} fullWidth />
