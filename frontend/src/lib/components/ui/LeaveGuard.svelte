<!-- Уход со страницы с несохранёнными правками и из правила с недописанным — через вопрос. -->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { pathIn } from '$lib/utils/pathIn';
	import ConfirmModal from './ConfirmModal.svelte';

	interface Props {
		dirty: boolean;
		/** Что пропадёт при уходе. */
		text: string;
		/** Согласие уйти: правки больше не нужны. */
		ondiscard: () => void;
		cancelLabel?: string;
		/** Недописанное в правиле или окне: его теряет и переход внутри страницы. */
		typed?: boolean;
		typedText?: string;
		/** Согласие уйти к списку или в другое правило: не нужно только недописанное. */
		ondrop?: () => void;
		/** Страница — все адреса под этим; нет — тот же маршрут с тем же id. */
		within?: string;
	}

	let { dirty, text, ondiscard, cancelLabel, typed = false, typedText, ondrop, within }: Props = $props();

	/** Продолжение ухода, пока открыт вопрос; `inside` — в пределах страницы. */
	let leave = $state.raw<{ go: () => void; inside: boolean } | null>(null);

	beforeNavigate((nav) => {
		if (!dirty) return;
		// Вкладка закрывается: свой вопрос здесь невозможен, спросит браузер.
		if (nav.type === 'leave') return nav.cancel();
		if (!nav.to) return;
		const { url } = nav.to;
		// Вкладка или правило открываются на этой же странице; тот же маршрут с другим id — уже другая.
		const inside = within
			? pathIn(within, url.pathname) !== undefined
			: nav.to.route.id === nav.from?.route.id && nav.to.params?.id === nav.from?.params?.id;
		const rule = url.searchParams.get('rule');
		if (inside && (!typed || rule === nav.from?.url.searchParams.get('rule'))) return;
		const delta = nav.type === 'popstate' ? nav.delta : undefined;
		nav.cancel();
		// «Назад» — шагом по истории: `goto` добавил бы запись, и следующее «Назад» вернуло бы сюда.
		const go = () => {
			if (nav.willUnload) location.href = url.href;
			else if (delta) history.go(delta);
			// К списку — на строку правила, а не в начало страницы.
			else void goto(url, { noScroll: inside && rule === null });
		};
		leave = { go, inside };
	});
</script>

<ConfirmModal
	open={leave !== null}
	title={m.tunnel_unsaved_title()}
	message={leave?.inside ? (typedText ?? text) : text}
	confirmLabel={m.tunnel_unsaved_confirm()}
	{cancelLabel}
	onConfirm={() => {
		if (leave?.inside) ondrop?.();
		else ondiscard();
		leave?.go();
		leave = null;
	}}
	onClose={() => (leave = null)}
/>
