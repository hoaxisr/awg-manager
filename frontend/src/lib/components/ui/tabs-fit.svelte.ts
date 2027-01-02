/**
 * Сколько вкладок помещается в строку Tabs: меряет скрытые строки и следит за
 * шириной контейнера. Создавать при инициализации компонента: внутри эффекты.
 */
import { countFitting, type MeasuredItem, type Tab } from './tabs-model';

// Space reserved for the "+N" chip.
const MORE_CHIP_WIDTH = 60;

interface Source {
    active: () => string;
    flatTabs: () => Tab[];
    hasMenus: () => boolean;
}

function measure(row: HTMLDivElement): MeasuredItem[] {
    // getBoundingClientRect() returns fractional pixels and, inside a
    // ResizeObserver callback, does not force an additional layout.
    // Children are tab chips plus span.tab-separator dividers. The
    // separator's horizontal margins are part of the row but not of its
    // rect; leaving them out let the row overflow by their sum.
    return (Array.from(row.children) as HTMLElement[]).map((el) => {
        const separator = el.tagName === 'SPAN';
        let width = el.getBoundingClientRect().width;
        if (separator) {
            const cs = getComputedStyle(el);
            width += parseFloat(cs.marginLeft) + parseFloat(cs.marginRight);
        }
        return { width, separator };
    });
}

export class TabsFit {
    containerEl = $state<HTMLDivElement>();
    measureEl = $state<HTMLDivElement>();
    flatMeasureEl = $state<HTMLDivElement>();
    // Whole row fits with menu groups flattened into separate chips.
    expanded = $state(false);
    visibleCount = $state(Infinity);
    #cachedContainerWidth = 0;

    constructor(private src: Source) {
        $effect(() => {
            // Re-run when tabs change (labels and badges move chip widths);
            // reuse cached container width so we don't force a redundant
            // layout read here.
            // The collapsed group chip shows the picked child's label and the
            // hidden-items dot, so its width follows `active` too.
            void src.flatTabs().map((t) => t.label + (t.badge ?? '')).join();
            void src.active();
            this.#recalc();
        });

        $effect(() => {
            if (!this.containerEl) return;
            const container = this.containerEl;
            const ro = new ResizeObserver((entries) => {
                // contentRect.width comes free from the ResizeObserver — the
                // browser already computed layout, no forced reflow.
                const own = entries.find((e) => e.target === container);
                if (own) this.#cachedContainerWidth = own.contentRect.width;
                this.#recalc();
            });
            ro.observe(container);
            // Чипы меняют ширину и без новых данных: шрифт догружается после первого замера.
            for (const row of [this.measureEl, this.flatMeasureEl]) if (row) ro.observe(row);
            return () => ro.disconnect();
        });
    }

    // containerWidth is passed in from ResizeObserver entries (free — no forced
    // layout) and cached so the tabs-change effect can reuse the last known
    // width without reading offsetWidth again.
    #recalc() {
        const containerWidth = this.#cachedContainerWidth;
        if (!this.measureEl || containerWidth === 0) return;
        const flatTabs = this.src.flatTabs();
        if (this.src.hasMenus() && this.flatMeasureEl && countFitting(measure(this.flatMeasureEl), containerWidth, MORE_CHIP_WIDTH) === flatTabs.length) {
            this.expanded = true;
            this.visibleCount = Infinity;
            return;
        }
        this.expanded = false;
        const items = measure(this.measureEl);
        if (items.length === 0) return;
        this.visibleCount = countFitting(items, containerWidth, MORE_CHIP_WIDTH);
    }
}
