<!-- Отказ в окне правки: «Не сохранено: причина», технический ответ — под раскрытием. Нет ошибки — нет и строки. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { failure } from '$lib/utils/failure';

	interface Props {
		/** Ошибка запроса как есть. */
		error: unknown;
		/** Что не вышло; по умолчанию «Не сохранено». */
		title?: string;
		/** Что ещё сказать после причины. */
		note?: string;
		/** Причина словами того, чей это отказ; иначе — общими. */
		reason?: string;
	}

	let { error, title, note, reason }: Props = $props();

	const f = $derived(error ? failure(error) : null);
</script>

{#if f}
	<div class="field-callout-warn save-error" role="alert">
		<p>{title ?? m.save_error_title()}: {reason ?? f.reason}</p>
		{#if note}<p>{note}</p>{/if}
		{#if f.details}
			<!-- Без переносов в разметке: pre-wrap показал бы их перед текстом. -->
			<details><summary>{m.failure_details()}</summary>{f.details}</details>
		{/if}
	</div>
{/if}

<style>
	.save-error {
		font-size: 13px;
	}

	p {
		margin: 0;
	}

	/* Вывод команды — построчно, даже если окно выравнивает текст по центру. */
	details {
		white-space: pre-wrap;
		text-align: left;
	}

	summary {
		cursor: pointer;
	}
</style>
