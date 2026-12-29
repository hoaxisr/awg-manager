<!-- Заголовок раздела с «?» за последним словом. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import FieldHint from './FieldHint.svelte';

	interface Props {
		title: string;
		help?: string;
		/** Для `aria-labelledby`: имя раздела — без «?». */
		id?: string;
	}

	let { title, help, id }: Props = $props();
</script>

<h2 class="kv-title"><span {id}>{title}</span>{#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label: title })} />{/if}</h2>
