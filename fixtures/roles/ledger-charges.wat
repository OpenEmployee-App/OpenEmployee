;; SPDX-License-Identifier: MIT
;; Positive amounts are charges; credits and zero contribute nothing.
(module
  (func (export "transform") (param i64) (result i64)
    local.get 0
    i64.const 0
    local.get 0
    i64.const 0
    i64.gt_s
    select))
