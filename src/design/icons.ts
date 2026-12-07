// Un icono por concepto. Para agregar uno: src/assets/icons/<nombre>.svg y una línea aquí.
import add_ from '../assets/icons/add.svg?raw'
import backup_ from '../assets/icons/backup.svg?raw'
import cancel_ from '../assets/icons/cancel.svg?raw'
import close_ from '../assets/icons/close.svg?raw'
import column_ from '../assets/icons/column.svg?raw'
import commit_ from '../assets/icons/commit.svg?raw'
import compare_ from '../assets/icons/compare.svg?raw'
import connect_ from '../assets/icons/connect.svg?raw'
import copy_ from '../assets/icons/copy.svg?raw'
import database_ from '../assets/icons/database.svg?raw'
import delete_ from '../assets/icons/delete.svg?raw'
import diagram_ from '../assets/icons/diagram.svg?raw'
import disconnect_ from '../assets/icons/disconnect.svg?raw'
import document_ from '../assets/icons/document.svg?raw'
import edit_ from '../assets/icons/edit.svg?raw'
import encrypted_ from '../assets/icons/encrypted.svg?raw'
import envLocal_ from '../assets/icons/env-local.svg?raw'
import envProduction_ from '../assets/icons/env-production.svg?raw'
import envStaging_ from '../assets/icons/env-staging.svg?raw'
import error_ from '../assets/icons/error.svg?raw'
import expand_ from '../assets/icons/expand.svg?raw'
import explain_ from '../assets/icons/explain.svg?raw'
import export_ from '../assets/icons/export.svg?raw'
import favorite_ from '../assets/icons/favorite.svg?raw'
import filter_ from '../assets/icons/filter.svg?raw'
import foreignKey_ from '../assets/icons/foreign-key.svg?raw'
import format_ from '../assets/icons/format.svg?raw'
import function_ from '../assets/icons/function.svg?raw'
import history_ from '../assets/icons/history.svg?raw'
import import_ from '../assets/icons/import.svg?raw'
import index_ from '../assets/icons/index.svg?raw'
import info_ from '../assets/icons/info.svg?raw'
import key_ from '../assets/icons/key.svg?raw'
import memory_ from '../assets/icons/memory.svg?raw'
import monitor_ from '../assets/icons/monitor.svg?raw'
import more_ from '../assets/icons/more.svg?raw'
import primaryKey_ from '../assets/icons/primary-key.svg?raw'
import readOnly_ from '../assets/icons/read-only.svg?raw'
import refresh_ from '../assets/icons/refresh.svg?raw'
import restore_ from '../assets/icons/restore.svg?raw'
import rollback_ from '../assets/icons/rollback.svg?raw'
import run_ from '../assets/icons/run.svg?raw'
import schedule_ from '../assets/icons/schedule.svg?raw'
import schema_ from '../assets/icons/schema.svg?raw'
import search_ from '../assets/icons/search.svg?raw'
import server_ from '../assets/icons/server.svg?raw'
import settings_ from '../assets/icons/settings.svg?raw'
import sort_ from '../assets/icons/sort.svg?raw'
import ssh_ from '../assets/icons/ssh.svg?raw'
import success_ from '../assets/icons/success.svg?raw'
import table_ from '../assets/icons/table.svg?raw'
import trigger_ from '../assets/icons/trigger.svg?raw'
import unencrypted_ from '../assets/icons/unencrypted.svg?raw'
import users_ from '../assets/icons/users.svg?raw'
import view_ from '../assets/icons/view.svg?raw'
import warning_ from '../assets/icons/warning.svg?raw'
import columns_ from '../assets/icons/columns.svg?raw'
import follow_ from '../assets/icons/follow.svg?raw'
import json_ from '../assets/icons/json.svg?raw'
import next_ from '../assets/icons/next.svg?raw'
import previous_ from '../assets/icons/previous.svg?raw'

export const ICONS = {
  columns: columns_,
  follow: follow_,
  json: json_,
  next: next_,
  previous: previous_,
  add: add_,
  backup: backup_,
  cancel: cancel_,
  close: close_,
  column: column_,
  commit: commit_,
  compare: compare_,
  connect: connect_,
  copy: copy_,
  database: database_,
  delete: delete_,
  diagram: diagram_,
  disconnect: disconnect_,
  document: document_,
  edit: edit_,
  encrypted: encrypted_,
  'env-local': envLocal_,
  'env-production': envProduction_,
  'env-staging': envStaging_,
  error: error_,
  expand: expand_,
  explain: explain_,
  export: export_,
  favorite: favorite_,
  filter: filter_,
  'foreign-key': foreignKey_,
  format: format_,
  function: function_,
  history: history_,
  import: import_,
  index: index_,
  info: info_,
  key: key_,
  memory: memory_,
  monitor: monitor_,
  more: more_,
  'primary-key': primaryKey_,
  'read-only': readOnly_,
  refresh: refresh_,
  restore: restore_,
  rollback: rollback_,
  run: run_,
  schedule: schedule_,
  schema: schema_,
  search: search_,
  server: server_,
  settings: settings_,
  sort: sort_,
  ssh: ssh_,
  success: success_,
  table: table_,
  trigger: trigger_,
  unencrypted: unencrypted_,
  users: users_,
  view: view_,
  warning: warning_,
}

export type IconName = keyof typeof ICONS
