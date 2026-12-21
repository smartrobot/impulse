// Mount a component the way the app does: a fresh Pinia store and PrimeVue.
import { mount, type MountingOptions } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import PrimeVue from "primevue/config";
import type { Component } from "vue";

// jsdom has no ResizeObserver; PrimeVue's TabList observes its size.
if (!("ResizeObserver" in globalThis)) {
  (globalThis as any).ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}

export function mountApp(component: Component, options: MountingOptions<any> = {}) {
  const pinia = createPinia();
  setActivePinia(pinia);
  return mount(component, {
    attachTo: document.body,
    ...options,
    global: { plugins: [pinia, [PrimeVue, { unstyled: true }]], ...(options.global ?? {}) },
  });
}
