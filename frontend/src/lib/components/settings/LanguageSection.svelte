<script lang="ts">
	import { Dropdown } from '$lib/components/ui';
	import { autoFormatLocale, DATE_FORMATS, LOCALE_LABELS, LOCALES, m, type DateFormat } from '$lib/i18n';
	import type { SettingsDraft } from './settingsDraft.svelte';

	interface Props {
		settings: SettingsDraft;
	}

	let { settings }: Props = $props();
	const draft = $derived(settings.draft);

	/** Подпись формата — 31 декабря в нём: у дня до 13-го не видно, где день, а где месяц. */
	function example(format: DateFormat): string {
		const tag = format === 'auto' ? autoFormatLocale(draft.locale) : format;
		const date = new Intl.DateTimeFormat(tag, { day: '2-digit', month: '2-digit', year: 'numeric' }).format(new Date(new Date().getFullYear(), 11, 31));
		return format === 'auto' ? m.settings_date_auto({ example: date }) : date;
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.settings_language_title()}</h2>
	<div class="kv-fields kv-fields-narrow">
		<Dropdown
			label={m.settings_panel_language()}
			value={draft.locale}
			options={LOCALES.map((l) => ({ value: l, label: LOCALE_LABELS[l] }))}
			disabled={settings.writing.busy}
			onchange={(v) => settings.set('locale', v)}
			fullWidth
		/>
		<Dropdown
			label={m.settings_date_format()}
			value={draft.dateFormat}
			options={DATE_FORMATS.map((f) => ({ value: f, label: example(f) }))}
			disabled={settings.writing.busy}
			onchange={(v) => settings.set('dateFormat', v)}
			fullWidth
		/>
	</div>
</section>
