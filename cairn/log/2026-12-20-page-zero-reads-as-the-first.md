---
cairn: log
change: page-zero-reads-as-the-first
landed: 2026-12-20
---

# Page 0 reads as the first

The envelope list of the `pim` module computed its `Email/query` position as `(page - 1) * size`, which underflowed on page 0: a panic in a debug build, a wrapped position in a release one. It now reads page 0 as page 1, saturating, as io-imap's paging and the envelope search already did. The unit test `an_envelope_list_reads_page_zero_as_the_first` failed on the old code with the panic.

Capability moved: pim.
