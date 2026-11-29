# A publication receipt must name the release-authority Mantle repository.
let Receipt = import "../../mantle-publication-receipt.ncl" in
let Published = import "../../receipts/mantle-spacewasm-molten-abi-7121cbbbc2d7.ncl" in
(Published & {
  mantle_repository | force = "github:someone/mantle",
}) | Receipt
