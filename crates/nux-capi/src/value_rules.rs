use crate::*;

pub const NUX_VALUE_RULE_NUMBER_MINIMUM: u32 = 1;
pub const NUX_VALUE_RULE_NUMBER_MAXIMUM: u32 = 2;
pub const NUX_VALUE_RULE_TEXT_MINIMUM: u32 = 3;
pub const NUX_VALUE_RULE_TEXT_MAXIMUM: u32 = 4;
pub const NUX_VALUE_RULE_ALLOWED_VALUES: u32 = 5;
pub const NUX_VALUE_RULE_ITEM_COUNT: u32 = 6;
pub const NUX_VALUE_RULE_PICKED_COUNT: u32 = 7;
pub const NUX_VALUE_RULE_LENGTH: u32 = 8;
pub const NUX_VALUE_RULE_PATTERN: u32 = 9;
pub const NUX_VALUE_RULE_REQUIRED: u32 = 10;
pub const NUX_VALUE_RULE_URL: u32 = 11;
pub const NUX_VALUE_RULE_DATE: u32 = 12;
pub const NUX_VALUE_RULE_MARK: u32 = 0;
pub const NUX_VALUE_RULE_REFUSE: u32 = 1;
pub const NUX_VALUE_RULE_HAS_MINIMUM: u32 = 1;
pub const NUX_VALUE_RULE_HAS_MAXIMUM: u32 = 2;

/// One ordered rule on a named model property. All strings are copied UTF-8.
/// number_bound is used by numeric minimum/maximum; text by text bounds and
/// pattern; values by allowed-values; picked_property by picked-count.
/// Count and length bounds use bound_flags to select minimum/maximum.
/// Unused operands must be zero or empty. code and message are caller-authored.
/// Numeric bounds require numbers; text bounds, length, pattern, URL and DATE
/// require strings; allowed-values accepts strings or enums; item/picked counts
/// require lists (picked_property names a boolean); required accepts number,
/// boolean, color, enum, string or list. This descriptor has no struct_size;
/// pass the current complete layout. Arrays and strings are borrowed only until
/// the installer returns and may then be released.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NuxValueRule {
    pub model: NuxStringView,
    pub property: NuxStringView,
    pub kind: u32,
    pub mode: u32,
    pub number_bound: f64,
    pub text: NuxStringView,
    pub values: *const NuxStringView,
    pub value_count: usize,
    pub picked_property: NuxStringView,
    pub bound_flags: u32,
    pub minimum: usize,
    pub maximum: usize,
    pub code: NuxStringView,
    pub message: NuxStringView,
}

/// One rule failure in write order, then installer order. attempted names the
/// written property and carries its attempted value. Refused writes never land
/// in the operation's change rows. Bytes remain borrowed until result free.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NuxValueRuleReportView {
    pub struct_size: u32,
    pub rule_index: usize,
    pub refused: u32,
    pub attempted: NuxViewModelChangeView,
}
impl Default for NuxValueRuleReportView {
    fn default() -> Self {
        Self {
            struct_size: std::mem::size_of::<Self>() as u32,
            rule_index: 0,
            refused: 0,
            attempted: NuxViewModelChangeView::default(),
        }
    }
}

#[cfg(feature = "legacy-runtime")]
fn copied(view: NuxStringView, bytes: &mut usize) -> Result<String, NuxStatus> {
    *bytes = bytes
        .checked_add(view.len)
        .ok_or(NuxStatus::LimitExceeded)?;
    if *bytes > MAX_PLAYER_STEP_RESULT_BYTES {
        return Err(NuxStatus::LimitExceeded);
    }
    with_utf8_view(view, str::to_owned)
}

#[cfg(feature = "legacy-runtime")]
unsafe fn rule(
    entry: &NuxValueRule,
    bytes: &mut usize,
) -> Result<nuxie::RuntimeValueRule, NuxStatus> {
    use nuxie::RuntimeValueRuleKind;
    let mode = match entry.mode {
        NUX_VALUE_RULE_MARK => nuxie::RuntimeValueRuleMode::Mark,
        NUX_VALUE_RULE_REFUSE => nuxie::RuntimeValueRuleMode::Refuse,
        _ => return Err(NuxStatus::InvalidArgument),
    };
    if entry.bound_flags & !(NUX_VALUE_RULE_HAS_MINIMUM | NUX_VALUE_RULE_HAS_MAXIMUM) != 0 {
        return Err(NuxStatus::InvalidArgument);
    }
    let counts = matches!(
        entry.kind,
        NUX_VALUE_RULE_ITEM_COUNT | NUX_VALUE_RULE_PICKED_COUNT | NUX_VALUE_RULE_LENGTH
    );
    let numeric = matches!(
        entry.kind,
        NUX_VALUE_RULE_NUMBER_MINIMUM | NUX_VALUE_RULE_NUMBER_MAXIMUM
    );
    let text_operand = matches!(
        entry.kind,
        NUX_VALUE_RULE_TEXT_MINIMUM | NUX_VALUE_RULE_TEXT_MAXIMUM | NUX_VALUE_RULE_PATTERN
    );
    if (!counts && (entry.bound_flags != 0 || entry.minimum != 0 || entry.maximum != 0))
        || (!numeric && entry.number_bound != 0.0)
        || (!text_operand && entry.text.len != 0)
        || (entry.kind != NUX_VALUE_RULE_ALLOWED_VALUES && entry.value_count != 0)
        || (entry.kind != NUX_VALUE_RULE_PICKED_COUNT && entry.picked_property.len != 0)
        || (entry.bound_flags & NUX_VALUE_RULE_HAS_MINIMUM == 0 && entry.minimum != 0)
        || (entry.bound_flags & NUX_VALUE_RULE_HAS_MAXIMUM == 0 && entry.maximum != 0)
    {
        return Err(NuxStatus::InvalidArgument);
    }
    let minimum = if entry.bound_flags & NUX_VALUE_RULE_HAS_MINIMUM != 0 {
        entry.minimum
    } else {
        0
    };
    let maximum = if entry.bound_flags & NUX_VALUE_RULE_HAS_MAXIMUM != 0 {
        entry.maximum
    } else {
        usize::MAX
    };
    let kind = match entry.kind {
        NUX_VALUE_RULE_NUMBER_MINIMUM => RuntimeValueRuleKind::NumberMinimum(entry.number_bound),
        NUX_VALUE_RULE_NUMBER_MAXIMUM => RuntimeValueRuleKind::NumberMaximum(entry.number_bound),
        NUX_VALUE_RULE_TEXT_MINIMUM => {
            RuntimeValueRuleKind::TextMinimum(copied(entry.text, bytes)?)
        }
        NUX_VALUE_RULE_TEXT_MAXIMUM => {
            RuntimeValueRuleKind::TextMaximum(copied(entry.text, bytes)?)
        }
        NUX_VALUE_RULE_PATTERN => RuntimeValueRuleKind::Pattern(copied(entry.text, bytes)?),
        NUX_VALUE_RULE_ALLOWED_VALUES => {
            if entry.value_count > 4096 {
                return Err(NuxStatus::LimitExceeded);
            }
            if entry.value_count != 0 && entry.values.is_null() {
                return Err(NuxStatus::NullArgument);
            }
            *bytes = bytes
                .checked_add(
                    entry
                        .value_count
                        .saturating_mul(std::mem::size_of::<NuxStringView>()),
                )
                .ok_or(NuxStatus::LimitExceeded)?;
            if *bytes > MAX_PLAYER_STEP_RESULT_BYTES {
                return Err(NuxStatus::LimitExceeded);
            }
            let values = if entry.value_count == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(entry.values, entry.value_count) }
            };
            RuntimeValueRuleKind::AllowedValues(
                values
                    .iter()
                    .map(|value| copied(*value, bytes))
                    .collect::<Result<_, _>>()?,
            )
        }
        NUX_VALUE_RULE_ITEM_COUNT => RuntimeValueRuleKind::ItemCount { minimum, maximum },
        NUX_VALUE_RULE_PICKED_COUNT => RuntimeValueRuleKind::PickedCount {
            property: copied(entry.picked_property, bytes)?,
            minimum,
            maximum,
        },
        NUX_VALUE_RULE_LENGTH => RuntimeValueRuleKind::Length { minimum, maximum },
        NUX_VALUE_RULE_REQUIRED => RuntimeValueRuleKind::Required,
        NUX_VALUE_RULE_URL => RuntimeValueRuleKind::Url,
        NUX_VALUE_RULE_DATE => RuntimeValueRuleKind::Date,
        _ => return Err(NuxStatus::InvalidArgument),
    };
    Ok(nuxie::RuntimeValueRule {
        model: copied(entry.model, bytes)?,
        property: copied(entry.property, bytes)?,
        kind,
        mode,
        code: copied(entry.code, bytes)?,
        message: copied(entry.message, bytes)?,
    })
}

/// Atomically replace this file's ordered rule table; NULL+0 removes it.
/// Bad names/kinds/bounds or invalid patterns refuse the whole table.
/// Use nux_file_set_value_rules_with_result to read an invalid pattern's code.
/// Existing values never cause install failure or emit operation reports.
/// Marker tables remain installed. Only explicitly named properties have rules.
/// Returns NULL_ARGUMENT for a NULL file or nonempty NULL input, HANDLE_MISMATCH
/// for a wrong handle kind, WRONG_THREAD off the owning thread, REENTRANT_CALL
/// during an active call or policy borrow, NOT_FOUND for absent model/property,
/// INVALID_ARGUMENT for invalid UTF-8, types, operands or patterns, and
/// LIMIT_EXCEEDED above 4096 rules/allowed values or 8 MiB of copied input.
/// Unexpected failures return RUNTIME_ERROR. Failed replacement keeps the table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_file_set_value_rules(
    file: *mut NuxFile,
    entries: *const NuxValueRule,
    count: usize,
) -> NuxStatus {
    unsafe { nux_file_set_value_rules_with_result(file, entries, count, ptr::null_mut()) }
}

/// Atomically replace rules with the same contract as nux_file_set_value_rules.
/// An invalid pattern returns INVALID_ARGUMENT and an owned diagnostic whose
/// code is the caller's rule code (bounded to 4096 UTF-8 bytes, as diagnostics
/// normally are). The previous table remains installed. Read the diagnostic
/// with nux_capi_result_diagnostic and release it with nux_capi_result_free.
/// out_result is optional and cleared before validation; successful installs
/// and non-pattern validation failures leave it NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_file_set_value_rules_with_result(
    file: *mut NuxFile,
    entries: *const NuxValueRule,
    count: usize,
    out_result: *mut *mut NuxCapiResult,
) -> NuxStatus {
    // Installation publishes only a diagnostic, with no new file handle.
    let no_file_out = ptr::null_mut::<*mut NuxFile>();
    ffi_guard_with_handle_result(no_file_out, out_result, HandleKind::File, || {
        let _call = match enter_handle(file, HandleKind::File) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(file) = (unsafe { file.as_ref() }) else {
            return NuxStatus::NullArgument;
        };
        if count > 4096 {
            return NuxStatus::LimitExceeded;
        }
        if count != 0 && entries.is_null() {
            return NuxStatus::NullArgument;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let install_error = |error: nuxie::RuntimeValuePolicyError| {
                if let nuxie::RuntimeValuePolicyError::InvalidPattern { code } = &error
                    && !out_result.is_null()
                {
                    publish_result(out_result, NuxStatus::InvalidArgument, "invalid pattern");
                    unsafe { (**out_result).code = bounded_diagnostic_bytes(code) };
                }
                value_policy::status(error)
            };
            let entries = if count == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(entries, count) }
            };
            let mut bytes = count.saturating_mul(std::mem::size_of::<NuxValueRule>());
            let owned = match entries
                .iter()
                .map(|entry| unsafe { rule(entry, &mut bytes) })
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(owned) => owned,
                Err(status) => return status,
            };
            let Ok(mut slot) = file.view_model_catalog.value_policy.try_borrow_mut() else {
                return NuxStatus::ReentrantCall;
            };
            if let Some(policy) = slot.as_mut() {
                return policy
                    .set_rules(&owned)
                    .map_or_else(install_error, |()| NuxStatus::Ok);
            }
            let Ok(legacy_file) = file.legacy_file() else {
                return NuxStatus::InvalidArgument;
            };
            let mut policy = nuxie::RuntimeValuePolicy::new(legacy_file.clone());
            match policy.set_rules(&owned) {
                Ok(()) => {
                    *slot = Some(policy);
                    NuxStatus::Ok
                }
                Err(error) => install_error(error),
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (file, entries, out_result);
            if count == 0 {
                NuxStatus::Ok
            } else {
                NuxStatus::InvalidArgument
            }
        }
    })
}

#[cfg(feature = "legacy-runtime")]
pub(super) unsafe fn report_view(
    report: &nuxie::RuntimeValueRuleReport,
    origin: u32,
    correlation_id: u64,
    out: *mut NuxValueRuleReportView,
) -> NuxStatus {
    let change = data_binding::OwnedViewModelChange {
        origin,
        correlation_id,
        change: nuxie::RuntimeViewModelChange {
            owner_instance_identity: report.owner_instance_identity,
            property_index: report.property_index,
            value: report.attempted.clone(),
        },
    };
    let value = NuxValueRuleReportView {
        rule_index: report.rule_index,
        refused: u32::from(report.refused),
        attempted: data_binding::view_model_change_view(&change),
        ..Default::default()
    };
    unsafe { write_caller_struct(out, &value, std::mem::size_of::<NuxValueRuleReportView>()) }
        .map_or_else(|status| status, |()| NuxStatus::Ok)
}

/// Read a rule report from a successful step, in attempted-write order.
/// NULL result/output returns NULL_ARGUMENT; wrong handle kind returns
/// HANDLE_MISMATCH; wrong thread returns WRONG_THREAD; active access returns
/// REENTRANT_CALL. A failed result returns its operation status. An absent index
/// returns NOT_FOUND. Initialize out.struct_size to sizeof(NuxValueRuleReportView);
/// a smaller buffer returns INVALID_STRUCT_SIZE. A larger buffer's tail is left
/// untouched. The nested attempted view is output, not a second input size.
/// Borrowed text bytes and retained list identities live until result free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_step_result_rule_report(
    result: *const NuxPlayerStepResult,
    index: usize,
    out: *mut NuxValueRuleReportView,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _call = match enter_handle(result, HandleKind::PlayerStepResult) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(result) = (unsafe { result.as_ref() }) else {
            return NuxStatus::NullArgument;
        };
        if result.status != NuxStatus::Ok {
            return result.status;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Some(report) = result.rule_reports.get(index) else {
                return NuxStatus::NotFound;
            };
            unsafe { report_view(report, NUX_VIEW_MODEL_CHANGE_ORIGIN_RUNTIME, 0, out) }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (index, out);
            NuxStatus::NotFound
        }
    })
}

/// Read one attempted list member's identity from a rule report.
/// NULL output returns NULL_ARGUMENT; otherwise it is cleared before validation.
/// Handle/thread/reentry and failed-result statuses match the report getter.
/// Missing report/item returns NOT_FOUND; a non-list report returns
/// INVALID_ARGUMENT. The returned identity belongs to the result's retained
/// attempted list and is available until result free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_step_result_rule_report_list_item(
    result: *const NuxPlayerStepResult,
    report_index: usize,
    item_index: usize,
    out_identity: *mut u64,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_identity.is_null() {
            return NuxStatus::NullArgument;
        }
        unsafe { *out_identity = 0 };
        let _call = match enter_handle(result, HandleKind::PlayerStepResult) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(result) = (unsafe { result.as_ref() }) else {
            return NuxStatus::NullArgument;
        };
        if result.status != NuxStatus::Ok {
            return result.status;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Some(report) = result.rule_reports.get(report_index) else {
                return NuxStatus::NotFound;
            };
            let RuntimeViewModelChangeValue::List(items) = &report.attempted else {
                return NuxStatus::InvalidArgument;
            };
            let Some(identity) = items.get(item_index) else {
                return NuxStatus::NotFound;
            };
            unsafe { *out_identity = *identity };
            NuxStatus::Ok
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (report_index, item_index);
            NuxStatus::NotFound
        }
    })
}
