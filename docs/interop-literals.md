# Interoperation literals (reviewed table)

Values a unit or its host software check, given verbatim because interoperation needs them. Each
is defined once in code; nothing else of vendor origin is in this repository.

| literal | value | where in code | source |
|---|---|---|---|
| IFF id / form type | `FORM` / `L6FF` | `hxpkg::literals::IFF_FORM`, `FORM_TYPE` | spec 01 §1 |
| chunk ids | `HEAD`, `dinf`, `data` | `CHUNK_*` | spec 01 §1 |
| HEAD constant words | `00010000 02010100 00210004 00000001` | `HEAD_CONST` | spec 01 §2 |
| dinf constant words | `00000000 02010100 00000000` | `DINF_CONST` | spec 01 §1 |
| archive magic + header | `L6IA`, `2 1 1 0x40 0x10` | `ARCHIVE_MAGIC`, `ARCHIVE_HEADER` | spec 01 §3 |
| record header length, word +0x0c | `0x224`, `4` | `RECORD_HEADER_LEN`, `RECORD_WORD_0C` | spec 01 §4 |
| storage header magic | `0x56112603` | `STORAGE_MAGIC` | spec 01 §4, spec 09 §2.1 |
| record kinds | 2 host, 3 host twin, 6 data | `KIND_*` | spec 01 §5 |
| host image magic / format, size limit | `0x230B0C5E` / 2, header 0x34 bytes, ≤ 4 MiB | `HOST_IMAGE_*` | spec 02 §4.1, spec 08 §7.4 |
| panel image magic | `0x31323334` | `PANEL_IMAGE_MAGIC` | spec 06 §2.1 |
| panel CRP word address and values | `0x2FC`; `0x12345678`, `0x87654321`, `0x43218765`, `0x4E697370` | `PANEL_CRP_*` | UM10562 / UM10470 "Code Read Protection" (public) |
| partition map | 16 × header LBA, capacity; record 9 read extent 0x8000 | `hxpkg::partition::MAP` | spec 09 §2.1 |
| header sector of the unit's own mark after an update | `0x2A3677` | `hxupdate::untouched::FLAG_HEADER` | the write log of an update in the simulator (crates/hxupdate PROTOCOL.md §4); slot format of spec 09 §3 |
| USB ids | `0e41:424a` (3.x), `0e41:4244` (older firmware) | `hxupdate::usb` | spec 08 §1; older PID from public kernel quirk lists |
| message header `ver` | 2 | `hxupdate::pipe` | spec 08 §6.1 |
| update service: port, selection | unit port `0x03EF` (node 0x03), service index 3 | `hxupdate::proto::Guesses`, `SERVICE_UPDATE` | spec 08 §6.1, §7.2 |
| update command numbers, request low byte | 1–10, 13; `0xAA` (host choice) | `hxupdate::proto::CMD_*` | spec 08 §7.4 |
| protocol id (cmd 1 reply) | `0x04040401` | `PROTOCOL_ID` | spec 08 §7.4 |
| info block (cmd 3 reply) | `16 3 1 0 2 0 3 1 0` | `INFO_BLOCK` (model only) | spec 08 §7.4 |
| select table (cmd 5 reply) | `0x1000 4 1 1 0x2710 2 1 0x2710 3 1 0x1388 4 2 1` | `SELECT_TABLE` (model only) | spec 08 §7.4 |
| status words | `0xFFFFFFFE/FD/FC/FB`, partition status 1/4/5 | `ST_*`, `PART_*` | spec 08 §7.4 |
