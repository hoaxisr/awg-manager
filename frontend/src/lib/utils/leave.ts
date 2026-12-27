/** Уход с панели на другой адрес, с полной загрузкой. Отдельным модулем — чтобы тест видел, куда. */
export const leave = (url: string) => window.location.assign(url);
