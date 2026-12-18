//! The Linux containment shim (`--contain-shim`): child subreaper, connects back to the kernel,
//! starts the CLI after `go`, kills its subtree on end of file. Owned by K1a (design 2.2, 2.2.1,
//! 8.2); empty until then. Declared for every Unix target; K1a may narrow it inside this module.
