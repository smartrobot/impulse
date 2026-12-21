<script setup lang="ts">
// The app's one modal (confirmations and alerts), rendered from useDialog().
import PDialog from "primevue/dialog";
import Button from "primevue/button";
import { dialogState as d, answer } from "./useDialog";
</script>

<template>
  <PDialog :visible="d.open" modal :closable="false" :header="d.title" append-to="self" :style="{ width: '34rem' }">
    <p>{{ d.body }}</p>
    <pre v-if="d.detail" class="detail">{{ d.detail }}</pre>
    <template #footer>
      <Button v-if="d.kind === 'confirm'" label="Cancel" severity="secondary" text data-testid="dialog-cancel" @click="answer(false)" />
      <Button :label="d.okLabel" data-testid="dialog-ok" @click="answer(true)" />
    </template>
  </PDialog>
</template>
