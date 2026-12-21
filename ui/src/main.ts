import { createApp } from "vue";
import { createPinia } from "pinia";
import PrimeVue from "primevue/config";
import { definePreset } from "@primeuix/themes";
import Aura from "@primeuix/themes/aura";
import { installPreviewMock } from "./previewMock";
import App from "./App.vue";
import "primeicons/primeicons.css";
import "./style.css";

installPreviewMock();

const ImpulsePreset = definePreset(Aura, {
  semantic: {
    primary: {
      50: "#FFFBEB",
      100: "#FEF3C7",
      200: "#FFE27A",
      300: "#FAD050",
      400: "#F5BD38",
      500: "#F2A92C",
      600: "#D98E1A",
      700: "#B57010",
      800: "#8F560C",
      900: "#6B3F09",
      950: "#422405",
    },
    colorScheme: {
      dark: {
        surface: {
          0: "#FFFFFF",
          50: "#F4F4F6",
          100: "#E4E4E8",
          200: "#C8C8D0",
          300: "#9E9EAA",
          400: "#787886",
          500: "#585864",
          600: "#3A3A44",
          700: "#26262F",
          800: "#17171D",
          900: "#111115",
          950: "#0A0A0B",
        },
        primary: {
          color: "#F2A92C",
          contrastColor: "#0A0A0B",
          hoverColor: "#FFE27A",
          activeColor: "#D98E1A",
        },
      },
    },
  },
  components: {
    tabs: {
      tablist: {
        background: "transparent",
        borderColor: "#262630",
      },
      tabpanel: {
        background: "transparent",
      },
      navButton: {
        background: "transparent",
      },
    },
  },
});

document.documentElement.classList.add("impulse-dark");

createApp(App)
  .use(createPinia())
  .use(PrimeVue, {
    theme: {
      preset: ImpulsePreset,
      options: { darkModeSelector: ".impulse-dark" },
    },
  })
  .mount("#app");
