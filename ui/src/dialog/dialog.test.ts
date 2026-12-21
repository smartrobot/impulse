import { flushPromises } from "@vue/test-utils";
import { mountApp } from "../test/mount";
import Dialog from "./Dialog.vue";
import { useDialog } from "./useDialog";

test("confirm resolves true on OK and false on Cancel", async () => {
  const w = mountApp(Dialog);
  const { confirm } = useDialog();
  const yes = confirm("Position 1", "Place the mic", "Measure");
  await flushPromises();
  expect(w.text()).toContain("Place the mic");
  await w.get("[data-testid=dialog-ok]").trigger("click");
  expect(await yes).toBe(true);
  const no = confirm("Position 2", "Place the mic");
  await flushPromises();
  await w.get("[data-testid=dialog-cancel]").trigger("click");
  expect(await no).toBe(false);
  w.unmount();
});

test("alert shows the detail verbatim", async () => {
  const w = mountApp(Dialog);
  const done = useDialog().alert("Not ready", "The receiver refused", "not ready: the Audyssey mic is not plugged in");
  await flushPromises();
  expect(w.get("pre").text()).toBe("not ready: the Audyssey mic is not plugged in");
  expect(w.find("[data-testid=dialog-cancel]").exists()).toBe(false);
  await w.get("[data-testid=dialog-ok]").trigger("click");
  await done;
  expect(w.find("pre").exists()).toBe(false);
  w.unmount();
});
