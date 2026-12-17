//! Bot library structure reader/writer, ported from `code/botlib/l_struct.c`.
//!
//! Field offsets and byte sizes mirror the C layout semantics:
//!
//! * `FT_CHAR`: 1 byte (signed unless `FT_UNSIGNED`)
//! * `FT_INT`: 4-byte little-endian integer (`i32`/`u32`)
//! * `FT_FLOAT`: 4-byte little-endian IEEE-754 float
//! * `FT_STRING`: [`MAX_STRINGFIELD`] bytes, NUL-terminated
//! * `FT_STRUCT`: nested [`StructDef`] starting at the field offset
//! * `FT_ARRAY`: `max_array` consecutive elements of the base type
//!
//! Reading and writing operate on safe `&mut [u8]`/`&[u8]` buffers with explicit
//! bounds checks instead of raw pointers. The C reader returns `1` on success
//! and `0` on both errors and EOF; here success is `Ok(())`
//! ([`ReadResult`]) and all C failure paths (including EOF) return
//! [`StructError`]. Nested-structure read errors propagate, and the writer
//! uses the nested field's offset (rather than the parent buffer base that the
//! C writer accidentally passed), keeping read/write round trips consistent.

use std::fmt;

use crate::precomp::{TT_FLOAT, TokenType};
use crate::script::{Script, ScriptError, strip_double_quotes, strip_single_quotes};

/// Size of an `FT_STRING` field in bytes (`MAX_STRINGFIELD`).
pub const MAX_STRINGFIELD: usize = 80;
/// Field type: character (`char`/`unsigned char`).
pub const FT_CHAR: i32 = 1;
/// Field type: 32-bit integer.
pub const FT_INT: i32 = 2;
/// Field type: 32-bit float.
pub const FT_FLOAT: i32 = 3;
/// Field type: fixed-size NUL-terminated string.
pub const FT_STRING: i32 = 4;
/// Field type: nested structure.
pub const FT_STRUCT: i32 = 6;
/// Mask selecting the base type from a field type value.
pub const FT_TYPE: i32 = 0x00FF;
/// Subtype flag: array of `max_array` elements.
pub const FT_ARRAY: i32 = 0x0100;
/// Subtype flag: bounded by `float_min`/`float_max`.
pub const FT_BOUNDED: i32 = 0x0200;
/// Subtype flag: unsigned integer value.
pub const FT_UNSIGNED: i32 = 0x0400;

/// Field type alias mirroring the `FT_*` bit flags.
pub type FieldType = i32;

/// Successful result of [`read_structure`] (C returned `qtrue`/`1` on success).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadResult;

/// Error returned by structure reading/writing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructError {
    /// Script filename when the error came from reading a script.
    pub filename: String,
    /// Script line when the error came from reading a script.
    pub line: u32,
    /// Human-readable error message.
    pub message: String,
}

impl StructError {
    fn reader_error(script: &Script, message: impl Into<String>) -> Self {
        Self {
            filename: script.filename().to_string(),
            line: script.line(),
            message: message.into(),
        }
    }

    fn writer_error(message: impl Into<String>) -> Self {
        Self {
            filename: String::new(),
            line: 0,
            message: message.into(),
        }
    }
}

impl From<ScriptError> for StructError {
    fn from(error: ScriptError) -> Self {
        Self {
            filename: error.filename,
            line: error.line,
            message: error.message,
        }
    }
}

impl fmt::Display for StructError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.filename.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(
                f,
                "file {}, line {}: {}",
                self.filename, self.line, self.message
            )
        }
    }
}

impl std::error::Error for StructError {}

/// Definition of one structure field (`fielddef_t` in `l_struct.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldDef {
    /// Field name as matched case-sensitively in structures.
    pub name: String,
    /// Byte offset relative to the containing structure.
    pub offset: usize,
    /// Base type plus `FT_ARRAY`/`FT_BOUNDED`/`FT_UNSIGNED` flags.
    pub field_type: FieldType,
    /// Number of elements for `FT_ARRAY` fields.
    pub max_array: usize,
    /// Minimum value for `FT_BOUNDED` fields.
    pub float_min: f32,
    /// Maximum value for `FT_BOUNDED` fields.
    pub float_max: f32,
    /// Nested definition for `FT_STRUCT` fields.
    pub substruct: Option<Box<StructDef>>,
}

impl FieldDef {
    /// Create a scalar field definition with default array/bounds metadata.
    #[must_use]
    pub fn new(name: impl Into<String>, offset: usize, field_type: FieldType) -> Self {
        Self {
            name: name.into(),
            offset,
            field_type,
            ..Self::default()
        }
    }

    /// Create an array field definition (`field_type | FT_ARRAY`).
    #[must_use]
    pub fn array(
        name: impl Into<String>,
        offset: usize,
        field_type: FieldType,
        max_array: usize,
    ) -> Self {
        Self {
            name: name.into(),
            offset,
            field_type: field_type | FT_ARRAY,
            max_array,
            ..Self::default()
        }
    }

    /// Mark the field as bounded with `min`/`max` (`FT_BOUNDED`).
    #[must_use]
    pub fn with_bounds(mut self, min: f32, max: f32) -> Self {
        self.field_type |= FT_BOUNDED;
        self.float_min = min;
        self.float_max = max;
        self
    }

    /// Mark an integer/char field as unsigned (`FT_UNSIGNED`).
    #[must_use]
    pub fn with_unsigned(mut self) -> Self {
        self.field_type |= FT_UNSIGNED;
        self
    }

    /// Attach a nested structure definition (`FT_STRUCT`).
    #[must_use]
    pub fn with_substruct(mut self, substruct: StructDef) -> Self {
        self.field_type = (self.field_type & !FT_TYPE) | FT_STRUCT;
        self.substruct = Some(Box::new(substruct));
        self
    }

    /// Base type with subtype flags cleared (`field_type & FT_TYPE`).
    #[must_use]
    pub const fn base_type(&self) -> i32 {
        self.field_type & FT_TYPE
    }

    /// Whether the field is an array.
    #[must_use]
    pub const fn is_array(&self) -> bool {
        self.field_type & FT_ARRAY != 0
    }

    /// Whether the field is bounded.
    #[must_use]
    pub const fn is_bounded(&self) -> bool {
        self.field_type & FT_BOUNDED != 0
    }

    /// Whether the field is unsigned.
    #[must_use]
    pub const fn is_unsigned(&self) -> bool {
        self.field_type & FT_UNSIGNED != 0
    }
}

/// Definition of a structure (`structdef_t` in `l_struct.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StructDef {
    /// Total byte size of the structure buffer.
    pub size: usize,
    /// Field definitions in output order.
    pub fields: Vec<FieldDef>,
}

impl StructDef {
    /// Create a structure definition.
    #[must_use]
    pub fn new(size: usize, fields: Vec<FieldDef>) -> Self {
        Self { size, fields }
    }

    /// Append a field definition, returning the updated structure definition.
    #[must_use]
    pub fn with_field(mut self, field: FieldDef) -> Self {
        self.fields.push(field);
        self
    }

    /// Find a field by exact name (C `FindField` uses `strcmp`).
    #[must_use]
    pub fn find_field(&self, name: &str) -> Option<&FieldDef> {
        find_field(&self.fields, name)
    }
}

/// `FindField`: find a field by exact (case-sensitive) name.
#[must_use]
pub fn find_field<'a>(fields: &'a [FieldDef], name: &str) -> Option<&'a FieldDef> {
    fields.iter().find(|field| field.name == name)
}

/// Find a field index by exact (case-sensitive) name.
#[must_use]
pub fn find_field_index(fields: &[FieldDef], name: &str) -> Option<usize> {
    fields.iter().position(|field| field.name == name)
}

fn element_size(field: &FieldDef) -> Option<usize> {
    match field.base_type() {
        FT_CHAR => Some(std::mem::size_of::<u8>()),
        FT_INT => Some(std::mem::size_of::<i32>()),
        FT_FLOAT => Some(std::mem::size_of::<f32>()),
        FT_STRING => Some(MAX_STRINGFIELD),
        FT_STRUCT => field.substruct.as_ref().map(|substruct| substruct.size),
        _ => None,
    }
}

fn field_span_error(
    script: &Script,
    field_name: &str,
    offset: usize,
    size: usize,
    buffer_len: usize,
) -> StructError {
    StructError::reader_error(
        script,
        format!(
            "field {field_name} at offset {offset} with size {size} exceeds structure size {buffer_len}"
        ),
    )
}

fn validate_reader_span(
    script: &Script,
    field_name: &str,
    offset: usize,
    size: usize,
    buffer_len: usize,
) -> Result<(), StructError> {
    let Some(end) = offset.checked_add(size) else {
        return Err(field_span_error(
            script, field_name, offset, size, buffer_len,
        ));
    };
    if end > buffer_len {
        return Err(field_span_error(
            script, field_name, offset, size, buffer_len,
        ));
    }
    Ok(())
}

fn f32_to_i64_trunc(value: f32) -> i64 {
    let truncated = value.trunc();
    if !truncated.is_finite() {
        return 0;
    }
    let text = format!("{truncated:.0}");
    text.parse::<i64>().unwrap_or_else(|_| {
        if truncated.is_sign_negative() {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}

fn i64_to_f32(value: i64) -> f32 {
    value.to_string().parse::<f32>().unwrap_or(0.0)
}

fn write_le_i32(
    script: &Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
    value: i32,
) -> Result<(), StructError> {
    validate_reader_span(
        script,
        &field.name,
        offset,
        std::mem::size_of::<i32>(),
        structure.len(),
    )?;
    let bytes = value.to_le_bytes();
    let Some(slot) = structure.get_mut(offset..offset + bytes.len()) else {
        return Err(field_span_error(
            script,
            &field.name,
            offset,
            bytes.len(),
            structure.len(),
        ));
    };
    slot.copy_from_slice(&bytes);
    Ok(())
}

fn write_le_f32(
    script: &Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
    value: f32,
) -> Result<(), StructError> {
    validate_reader_span(
        script,
        &field.name,
        offset,
        std::mem::size_of::<f32>(),
        structure.len(),
    )?;
    let bytes = value.to_le_bytes();
    let Some(slot) = structure.get_mut(offset..offset + bytes.len()) else {
        return Err(field_span_error(
            script,
            &field.name,
            offset,
            bytes.len(),
            structure.len(),
        ));
    };
    slot.copy_from_slice(&bytes);
    Ok(())
}

fn write_byte(
    script: &Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
    value: u8,
) -> Result<(), StructError> {
    validate_reader_span(script, &field.name, offset, 1, structure.len())?;
    let Some(slot) = structure.get_mut(offset) else {
        return Err(field_span_error(
            script,
            &field.name,
            offset,
            1,
            structure.len(),
        ));
    };
    *slot = value;
    Ok(())
}

/// `ReadNumber`: parse an integer or float token for `field` at `offset`.
///
/// # Errors
///
/// Returns an error on tokenizer failures, type mismatches, unsigned minus
/// signs, or out-of-range/bounded values.
#[expect(
    clippy::too_many_lines,
    reason = "mirrors the C ReadNumber float/integer/bounds/storage branches"
)]
pub fn read_number(
    script: &mut Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
) -> Result<(), StructError> {
    let mut token = script.ps_expect_any_token()?;
    let mut negative = false;
    if token.kind == TokenType::Punctuation {
        if field.is_unsigned() {
            return Err(StructError::reader_error(
                script,
                format!("expected unsigned value, found {}", token.string),
            ));
        }
        if token.string != "-" {
            return Err(StructError::reader_error(
                script,
                format!("unexpected punctuation {}", token.string),
            ));
        }
        negative = true;
        token = script.ps_expect_any_token()?;
    }
    if token.kind != TokenType::Number {
        return Err(StructError::reader_error(
            script,
            format!("expected number, found {}", token.string),
        ));
    }
    if token.subtype & TT_FLOAT != 0 {
        if field.base_type() != FT_FLOAT {
            return Err(StructError::reader_error(script, "unexpected float"));
        }
        let mut float_value = token.float_value;
        if negative {
            float_value = -float_value;
        }
        if field.is_bounded() && (float_value < field.float_min || float_value > field.float_max) {
            return Err(StructError::reader_error(
                script,
                format!(
                    "float out of range [{:.6}, {:.6}]",
                    field.float_min, field.float_max
                ),
            ));
        }
        return write_le_f32(script, field, structure, offset, float_value);
    }

    let int_value = i64::from_ne_bytes(token.int_value.to_ne_bytes());
    let int_value = if negative {
        int_value.wrapping_neg()
    } else {
        int_value
    };
    let mut int_min: i64 = 0;
    let mut int_max: i64 = 0;
    if field.base_type() == FT_CHAR {
        if field.is_unsigned() {
            int_min = 0;
            int_max = 255;
        } else {
            int_min = -128;
            int_max = 127;
        }
    }
    if field.base_type() == FT_INT {
        if field.is_unsigned() {
            int_min = 0;
            int_max = 65_535;
        } else {
            int_min = -32_768;
            int_max = 32_767;
        }
    }
    if field.base_type() == FT_CHAR || field.base_type() == FT_INT {
        if field.is_bounded() {
            int_min = int_min.max(f32_to_i64_trunc(field.float_min));
            int_max = int_max.min(f32_to_i64_trunc(field.float_max));
        }
        if int_value < int_min || int_value > int_max {
            return Err(StructError::reader_error(
                script,
                format!("value {int_value} out of range [{int_min}, {int_max}]"),
            ));
        }
    } else if field.base_type() == FT_FLOAT && field.is_bounded() {
        let value = i64_to_f32(int_value);
        if value < field.float_min || value > field.float_max {
            return Err(StructError::reader_error(
                script,
                format!(
                    "value {int_value} out of range [{:.6}, {:.6}]",
                    field.float_min, field.float_max
                ),
            ));
        }
    }
    match field.base_type() {
        FT_CHAR => {
            let byte = u8::try_from(int_value & 0xFF).unwrap_or(0);
            write_byte(script, field, structure, offset, byte)
        }
        FT_INT => {
            let value = i32::try_from(int_value).unwrap_or(0);
            write_le_i32(script, field, structure, offset, value)
        }
        FT_FLOAT => {
            let value = i64_to_f32(int_value);
            write_le_f32(script, field, structure, offset, value)
        }
        _ => Ok(()),
    }
}

/// `ReadChar`: parse a single-quoted literal or fall back to [`read_number`].
///
/// # Errors
///
/// Returns an error on tokenizer failures or invalid numeric values.
pub fn read_char(
    script: &mut Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
) -> Result<(), StructError> {
    let token = script.ps_expect_any_token()?;
    if token.kind == TokenType::Literal {
        let stripped = strip_single_quotes(&token.string);
        let byte = stripped.as_bytes().first().copied().unwrap_or(0);
        write_byte(script, field, structure, offset, byte)?;
        Ok(())
    } else {
        script.ps_unread_last_token();
        read_number(script, field, structure, offset)
    }
}

/// `ReadString`: parse a double-quoted string into an `FT_STRING` field.
///
/// Copies at most `MAX_STRINGFIELD - 1` bytes and NUL-terminates the field.
///
/// # Errors
///
/// Returns an error on tokenizer failures, wrong token types, or field bounds.
pub fn read_string(
    script: &mut Script,
    field: &FieldDef,
    structure: &mut [u8],
    offset: usize,
) -> Result<(), StructError> {
    let token = script.ps_expect_token_type(TokenType::String, 0)?;
    validate_reader_span(
        script,
        &field.name,
        offset,
        MAX_STRINGFIELD,
        structure.len(),
    )?;
    let value = strip_double_quotes(&token.string);
    let bytes = value.as_bytes();
    let copy_len = bytes.len().min(MAX_STRINGFIELD - 1);
    let Some(slot) = structure.get_mut(offset..offset + MAX_STRINGFIELD) else {
        return Err(field_span_error(
            script,
            &field.name,
            offset,
            MAX_STRINGFIELD,
            structure.len(),
        ));
    };
    if let (Some(dst), Some(src)) = (slot.get_mut(..copy_len), bytes.get(..copy_len)) {
        dst.copy_from_slice(src);
    }
    if let Some(terminator) = slot.get_mut(copy_len) {
        *terminator = 0;
    }
    Ok(())
}

/// `ReadStructure`: read a `{ ... }` structure definition into `structure`.
///
/// Returns `Ok(())` on success; C's `0`/`qfalse` return (including EOF) maps
/// to `Err(StructError)`.
///
/// # Errors
///
/// Returns an error on tokenizer failures, unknown fields, malformed arrays,
/// out-of-range values, missing nested definitions, or out-of-bounds offsets.
pub fn read_structure(
    script: &mut Script,
    def: &StructDef,
    structure: &mut [u8],
) -> Result<ReadResult, StructError> {
    script.ps_expect_token_string("{")?;
    loop {
        let token = script.ps_expect_any_token()?;
        if token.string == "}" {
            break;
        }
        let field = find_field(&def.fields, &token.string).ok_or_else(|| {
            StructError::reader_error(script, format!("unknown structure field {}", token.string))
        })?;
        let is_array = field.is_array();
        let mut remaining = if is_array { field.max_array } else { 1 };
        if is_array {
            script.ps_expect_token_string("{")?;
        }
        let mut offset = field.offset;
        while remaining > 0 {
            remaining -= 1;
            if is_array && script.ps_check_token_string("}") {
                break;
            }
            let Some(size) = element_size(field) else {
                if field.base_type() == FT_STRUCT && field.substruct.is_none() {
                    return Err(StructError::reader_error(
                        script,
                        "BUG: no sub structure defined",
                    ));
                }
                return Err(StructError::reader_error(
                    script,
                    format!("unsupported field type {}", field.field_type),
                ));
            };
            validate_reader_span(script, &field.name, offset, size, structure.len())?;
            match field.base_type() {
                FT_CHAR => read_char(script, field, structure, offset)?,
                FT_INT | FT_FLOAT => read_number(script, field, structure, offset)?,
                FT_STRING => read_string(script, field, structure, offset)?,
                FT_STRUCT => {
                    let Some(substruct) = field.substruct.as_deref() else {
                        return Err(StructError::reader_error(
                            script,
                            "BUG: no sub structure defined",
                        ));
                    };
                    let Some(slot) = structure.get_mut(offset..offset + size) else {
                        return Err(field_span_error(
                            script,
                            &field.name,
                            offset,
                            size,
                            structure.len(),
                        ));
                    };
                    read_structure(script, substruct, slot)?;
                }
                _ => {
                    return Err(StructError::reader_error(
                        script,
                        format!("unsupported field type {}", field.field_type),
                    ));
                }
            }
            offset = offset.checked_add(size).ok_or_else(|| {
                StructError::reader_error(script, format!("field {} offset overflow", field.name))
            })?;
            if is_array {
                let next = script.ps_expect_any_token()?;
                if next.string == "}" {
                    break;
                }
                if next.string != "," {
                    return Err(StructError::reader_error(
                        script,
                        format!("expected a comma, found {}", next.string),
                    ));
                }
            }
        }
    }
    Ok(ReadResult)
}

/// `WriteIndent`: return `indent` tab characters.
#[must_use]
pub fn write_indent(indent: usize) -> String {
    "\t".repeat(indent)
}

/// `WriteFloat`: format a float with `%f`-style six decimal places, then strip
/// trailing zeros and a trailing decimal point.
#[must_use]
pub fn write_float(value: f32) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    let mut buffer = format!("{value:.6}");
    while buffer.len() > 1 {
        match buffer.as_bytes().last().copied() {
            Some(b'0') => {
                buffer.pop();
            }
            Some(b'.') => {
                buffer.pop();
                break;
            }
            _ => break,
        }
    }
    buffer
}

fn render_i32_fields(structure: &[u8], offset: usize) -> Result<[u8; 4], StructError> {
    let Some(end) = offset.checked_add(std::mem::size_of::<i32>()) else {
        return Err(StructError::writer_error(format!(
            "field at offset {offset} overflows structure size"
        )));
    };
    let Some(bytes) = structure.get(offset..end) else {
        return Err(StructError::writer_error(format!(
            "field at offset {offset} with size {} exceeds structure size {}",
            std::mem::size_of::<i32>(),
            structure.len()
        )));
    };
    let mut array = [0_u8; 4];
    array.copy_from_slice(bytes);
    Ok(array)
}

fn render_f32_fields(structure: &[u8], offset: usize) -> Result<[u8; 4], StructError> {
    let Some(end) = offset.checked_add(std::mem::size_of::<f32>()) else {
        return Err(StructError::writer_error(format!(
            "field at offset {offset} overflows structure size"
        )));
    };
    let Some(bytes) = structure.get(offset..end) else {
        return Err(StructError::writer_error(format!(
            "field at offset {offset} with size {} exceeds structure size {}",
            std::mem::size_of::<f32>(),
            structure.len()
        )));
    };
    let mut array = [0_u8; 4];
    array.copy_from_slice(bytes);
    Ok(array)
}

fn render_field_value(
    field: &FieldDef,
    structure: &[u8],
    offset: usize,
    indent: usize,
) -> Result<String, StructError> {
    match field.base_type() {
        FT_CHAR => {
            let Some(&byte) = structure.get(offset) else {
                return Err(StructError::writer_error(format!(
                    "field {} at offset {offset} with size 1 exceeds structure size {}",
                    field.name,
                    structure.len()
                )));
            };
            if field.is_unsigned() {
                Ok(u32::from(byte).to_string())
            } else {
                Ok(i32::from(i8::from_ne_bytes([byte])).to_string())
            }
        }
        FT_INT => {
            let bytes = render_i32_fields(structure, offset)?;
            if field.is_unsigned() {
                Ok(u32::from_le_bytes(bytes).to_string())
            } else {
                Ok(i32::from_le_bytes(bytes).to_string())
            }
        }
        FT_FLOAT => {
            let bytes = render_f32_fields(structure, offset)?;
            Ok(write_float(f32::from_le_bytes(bytes)))
        }
        FT_STRING => {
            let Some(end) = offset.checked_add(MAX_STRINGFIELD) else {
                return Err(StructError::writer_error(format!(
                    "field {} offset overflow",
                    field.name
                )));
            };
            let Some(bytes) = structure.get(offset..end) else {
                return Err(StructError::writer_error(format!(
                    "field {} at offset {offset} with size {MAX_STRINGFIELD} exceeds structure size {}",
                    field.name,
                    structure.len()
                )));
            };
            let length = bytes
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(bytes.len());
            let text = String::from_utf8_lossy(&bytes[..length]);
            Ok(format!("\"{text}\""))
        }
        FT_STRUCT => {
            let Some(substruct) = field.substruct.as_deref() else {
                return Err(StructError::writer_error("BUG: no sub structure defined"));
            };
            let Some(end) = offset.checked_add(substruct.size) else {
                return Err(StructError::writer_error(format!(
                    "field {} offset overflow",
                    field.name
                )));
            };
            let Some(slot) = structure.get(offset..end) else {
                return Err(StructError::writer_error(format!(
                    "field {} at offset {offset} with size {} exceeds structure size {}",
                    field.name,
                    substruct.size,
                    structure.len()
                )));
            };
            write_struct_with_indent(substruct, slot, indent)
        }
        _ => Err(StructError::writer_error(format!(
            "unsupported field type {}",
            field.field_type
        ))),
    }
}

fn write_struct_with_indent_into(
    def: &StructDef,
    structure: &[u8],
    indent: usize,
    output: &mut String,
) -> Result<(), StructError> {
    output.push_str(&write_indent(indent));
    output.push_str("{\r\n");
    let child_indent = indent.saturating_add(1);
    for field in &def.fields {
        output.push_str(&write_indent(child_indent));
        output.push_str(&field.name);
        output.push('\t');
        let mut offset = field.offset;
        let is_array = field.is_array();
        let count = if is_array { field.max_array } else { 1 };
        if is_array {
            output.push('{');
        }
        if count > 0 {
            for index in 0..count {
                let value = render_field_value(field, structure, offset, child_indent)?;
                output.push_str(&value);
                let Some(size) = element_size(field) else {
                    let base = field.base_type();
                    return Err(StructError::writer_error(format!(
                        "unsupported field type {}",
                        if base == FT_STRUCT && field.substruct.is_none() {
                            FT_STRUCT
                        } else {
                            field.field_type
                        }
                    )));
                };
                offset = offset.checked_add(size).ok_or_else(|| {
                    StructError::writer_error(format!("field {} offset overflow", field.name))
                })?;
                if is_array {
                    if index + 1 < count {
                        output.push(',');
                    } else {
                        output.push('}');
                    }
                }
            }
        }
        output.push_str("\r\n");
    }
    output.push_str(&write_indent(indent));
    output.push_str("}\r\n");
    Ok(())
}

/// `WriteStructWithIndent`: render `structure` using `def` at `indent` tabs.
///
/// # Errors
///
/// Returns an error when a field offset/size exceeds the buffer, a nested
/// definition is missing, or a field type is unsupported.
pub fn write_struct_with_indent(
    def: &StructDef,
    structure: &[u8],
    indent: usize,
) -> Result<String, StructError> {
    let mut output = String::new();
    write_struct_with_indent_into(def, structure, indent, &mut output)?;
    Ok(output)
}

/// `WriteStructure`: render `structure` at top-level indentation.
///
/// # Errors
///
/// Returns an error when a field offset/size exceeds the buffer, a nested
/// definition is missing, or a field type is unsupported.
pub fn write_structure(def: &StructDef, structure: &[u8]) -> Result<String, StructError> {
    write_struct_with_indent(def, structure, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested_def() -> StructDef {
        StructDef::new(
            8,
            vec![
                FieldDef::new("x", 0, FT_CHAR),
                FieldDef::new("y", 4, FT_INT),
            ],
        )
    }

    fn big_def() -> StructDef {
        let nested = nested_def();
        StructDef::new(
            144,
            vec![
                FieldDef::new("letter", 0, FT_CHAR),
                FieldDef::new("uchar", 1, FT_CHAR).with_unsigned(),
                FieldDef::new("count", 4, FT_INT),
                FieldDef::new("ucount", 8, FT_INT).with_unsigned(),
                FieldDef::new("speed", 12, FT_FLOAT),
                FieldDef::new("range", 16, FT_FLOAT).with_bounds(0.0, 10.0),
                FieldDef::new("level", 20, FT_INT).with_bounds(1.0, 5.0),
                FieldDef::new("name", 24, FT_STRING),
                FieldDef::array("mins", 104, FT_FLOAT, 3),
                FieldDef::array("flags", 116, FT_CHAR, 4).with_unsigned(),
                FieldDef::new("nested", 120, FT_STRUCT).with_substruct(nested.clone()),
                FieldDef::array("items", 128, FT_STRUCT, 2).with_substruct(nested),
            ],
        )
    }

    const BIG_SCRIPT: &str = "\
{
  letter 'A'
  uchar 200
  count -42
  ucount 50000
  speed 3.5
  range 7.25
  level 3
  name \"soldier\"
  mins { 1, 2.5, -3 }
  flags { 1, 2, 250, 255 }
  nested { x 'Z' y 1234 }
  items { { x 'a' y 1 }, { x 'b' y 2 } }
}
";

    fn i32_at(buffer: &[u8], offset: usize) -> i32 {
        let bytes: [u8; 4] = buffer[offset..offset + 4].try_into().expect("four bytes");
        i32::from_le_bytes(bytes)
    }

    fn u32_at(buffer: &[u8], offset: usize) -> u32 {
        let bytes: [u8; 4] = buffer[offset..offset + 4].try_into().expect("four bytes");
        u32::from_le_bytes(bytes)
    }

    fn f32_at(buffer: &[u8], offset: usize) -> f32 {
        let bytes: [u8; 4] = buffer[offset..offset + 4].try_into().expect("four bytes");
        f32::from_le_bytes(bytes)
    }

    fn put_i32(buffer: &mut [u8], offset: usize, value: i32) {
        buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_f32(buffer: &mut [u8], offset: usize, value: f32) {
        buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn field_defs_find_field_and_builders() {
        let def = big_def();
        assert_eq!(def.size, 144, "big struct size");
        let field = find_field(&def.fields, "name").expect("find name");
        assert_eq!(field.offset, 24, "name offset");
        assert_eq!(field.field_type, FT_STRING, "name type");
        assert!(
            find_field(&def.fields, "Name").is_none(),
            "FindField is case-sensitive"
        );
        assert_eq!(
            find_field_index(&def.fields, "items"),
            Some(11),
            "field index"
        );
        assert_eq!(
            def.find_field("nested").map(|field| field.offset),
            Some(120)
        );
        assert!(def.find_field("missing").is_none(), "missing field");

        let array_unsigned = FieldDef::array("u", 8, FT_CHAR, 4)
            .with_unsigned()
            .with_bounds(1.0, 9.0);
        assert_eq!(array_unsigned.base_type(), FT_CHAR, "base type");
        assert!(array_unsigned.is_array(), "array flag");
        assert!(array_unsigned.is_unsigned(), "unsigned flag");
        assert!(array_unsigned.is_bounded(), "bounded flag");
        assert_eq!(array_unsigned.max_array, 4, "max array");

        let nested = FieldDef::array("s", 0, FT_STRUCT, 2).with_substruct(nested_def());
        assert_eq!(
            nested.field_type,
            FT_STRUCT | FT_ARRAY,
            "substruct keeps array"
        );
        assert!(nested.substruct.is_some(), "substruct attached");
        assert_eq!(nested.base_type(), FT_STRUCT, "substruct base type");

        let default_def = StructDef::default();
        assert_eq!(default_def.size, 0, "default size");
        assert!(default_def.fields.is_empty(), "default fields");
        let default_field = FieldDef::default();
        assert_eq!(default_field.name, "", "default field name");
        assert_eq!(default_field.field_type, 0, "default field type");
        let built = StructDef::new(2, Vec::new()).with_field(FieldDef::new("c", 0, FT_CHAR));
        assert_eq!(built.fields.len(), 1, "with_field appends");
    }

    #[test]
    fn read_structure_all_field_types_offsets_and_values() {
        let def = big_def();
        let mut script = Script::load_memory("big", BIG_SCRIPT.as_bytes()).expect("load script");
        let mut buffer = vec![0_u8; def.size];
        let result: ReadResult =
            read_structure(&mut script, &def, &mut buffer).expect("read structure");
        assert_eq!(result, ReadResult, "complete result");
        assert!(script.diagnostics().is_empty(), "no script diagnostics");

        assert_eq!(buffer[0], b'A', "char field");
        assert_eq!(buffer[1], 200, "unsigned char field");
        assert_eq!(i32_at(&buffer, 4), -42, "signed int field");
        assert_eq!(u32_at(&buffer, 8), 50_000, "unsigned int field");
        assert!((f32_at(&buffer, 12) - 3.5).abs() < 0.0001, "float field");
        assert!((f32_at(&buffer, 16) - 7.25).abs() < 0.0001, "bounded float");
        assert_eq!(i32_at(&buffer, 20), 3, "bounded int");
        let name_end = buffer[24..104]
            .iter()
            .position(|&byte| byte == 0)
            .expect("string terminator");
        assert_eq!(
            String::from_utf8_lossy(&buffer[24..24 + name_end]),
            "soldier",
            "string field"
        );
        assert!((f32_at(&buffer, 104) - 1.0).abs() < 0.0001, "array float 0");
        assert!((f32_at(&buffer, 108) - 2.5).abs() < 0.0001, "array float 1");
        assert!((f32_at(&buffer, 112) + 3.0).abs() < 0.0001, "array float 2");
        assert_eq!(&buffer[116..120], &[1, 2, 250, 255], "unsigned char array");
        assert_eq!(buffer[120], b'Z', "nested char");
        assert_eq!(i32_at(&buffer, 124), 1234, "nested int");
        assert_eq!(buffer[128], b'a', "nested array item 0 char");
        assert_eq!(i32_at(&buffer, 132), 1, "nested array item 0 int");
        assert_eq!(buffer[136], b'b', "nested array item 1 char");
        assert_eq!(i32_at(&buffer, 140), 2, "nested array item 1 int");
    }

    #[test]
    fn read_number_variants_char_fallback_early_array_and_string_truncation() {
        let nested = StructDef::new(
            100,
            vec![
                FieldDef::new("c", 0, FT_CHAR),
                FieldDef::new("f", 4, FT_FLOAT),
                FieldDef::array("mins", 8, FT_FLOAT, 3),
                FieldDef::new("s", 20, FT_STRING),
            ],
        );
        let text = "{ c 66 f -2 mins { 1, 2 } s \"abcdef\" }";
        let mut script = Script::load_memory("variants", text.as_bytes()).expect("load");
        let mut buffer = vec![0_u8; nested.size];
        read_structure(&mut script, &nested, &mut buffer).expect("read variants");
        assert_eq!(buffer[0], 66, "char numeric fallback");
        assert!(
            (f32_at(&buffer, 4) + 2.0).abs() < 0.0001,
            "float from negative int"
        );
        assert!((f32_at(&buffer, 8) - 1.0).abs() < 0.0001, "early array 0");
        assert!((f32_at(&buffer, 12) - 2.0).abs() < 0.0001, "early array 1");
        assert_eq!(f32_at(&buffer, 16), 0.0, "early array remaining zero");
        assert_eq!(buffer[20], b'a', "string start");

        let long_string = format!("{{ s \"{}\" }}", "x".repeat(100));
        let mut script = Script::load_memory("longstr", long_string.as_bytes()).expect("load");
        let mut buffer = vec![0_u8; nested.size];
        read_structure(&mut script, &nested, &mut buffer).expect("read long string");
        assert_eq!(buffer[20], b'x', "truncated string first byte");
        assert_eq!(buffer[20 + 78], b'x', "truncated string last copied byte");
        assert_eq!(buffer[20 + 79], 0, "truncated string terminator");

        let def = StructDef::new(8, vec![FieldDef::new("c", 0, FT_CHAR)]);
        let mut script = Script::load_memory("escaped_char", b"{ c '\\n' }").expect("load");
        let mut buffer = vec![0_u8; def.size];
        read_structure(&mut script, &def, &mut buffer).expect("read escaped char");
        assert_eq!(buffer[0], b'\n', "escaped literal char");

        let mut script = Script::load_memory("unsigned_literal", b"{ u 'A' }").expect("load");
        let unsigned = StructDef::new(1, vec![FieldDef::new("u", 0, FT_CHAR).with_unsigned()]);
        let mut buffer = vec![0_u8; 1];
        read_structure(&mut script, &unsigned, &mut buffer).expect("read unsigned literal");
        assert_eq!(buffer[0], b'A', "literal bypasses unsigned number check");
    }

    #[test]
    fn read_structure_errors_bounds_types_and_unknown_fields() {
        let nested_ok = nested_def();
        let def = StructDef::new(
            144,
            vec![
                FieldDef::new("letter", 0, FT_CHAR),
                FieldDef::new("uchar", 1, FT_CHAR).with_unsigned(),
                FieldDef::new("count", 4, FT_INT),
                FieldDef::new("speed", 12, FT_FLOAT),
                FieldDef::new("range", 16, FT_FLOAT).with_bounds(0.0, 10.0),
                FieldDef::new("level", 20, FT_INT).with_bounds(1.0, 5.0),
                FieldDef::new("name", 24, FT_STRING),
                FieldDef::array("mins", 104, FT_FLOAT, 3),
                FieldDef::new("nested", 120, FT_STRUCT).with_substruct(nested_ok),
            ],
        );
        let cases: &[(&str, &str)] = &[
            ("{ letter 128 }", "out of range"),
            ("{ count 40000 }", "out of range"),
            ("{ uchar -1 }", "expected unsigned value"),
            ("{ letter + }", "unexpected punctuation"),
            ("{ count 1.5 }", "unexpected float"),
            ("{ count name }", "expected number"),
            ("{ name 5 }", "expected a string"),
            ("{ range 11.0 }", "float out of range"),
            ("{ range 11 }", "out of range"),
            ("{ level 6 }", "out of range"),
            ("{ bogus 1 }", "unknown structure field bogus"),
            ("{ mins { 1 2 } }", "expected a comma"),
            ("{", "couldn't read expected token"),
            ("", "couldn't find expected {"),
            ("{ name \"unterminated }", "missing trailing quote"),
        ];
        for &(text, expected) in cases {
            let mut script = Script::load_memory("bad", text.as_bytes()).expect("load");
            let mut buffer = vec![0_u8; def.size];
            let error = read_structure(&mut script, &def, &mut buffer)
                .expect_err("expected structure error");
            assert!(
                error.message.contains(expected),
                "text {text:?}: expected {expected:?} in {:?}",
                error.message
            );
        }

        let missing_sub = StructDef::new(8, vec![FieldDef::new("bad", 0, FT_STRUCT)]);
        let mut script = Script::load_memory("missing_sub", b"{ bad { } }").expect("load");
        let mut buffer = vec![0_u8; 8];
        let error = read_structure(&mut script, &missing_sub, &mut buffer)
            .expect_err("missing substructure");
        assert!(
            error.message.contains("BUG: no sub structure defined"),
            "message was {}",
            error.message
        );

        let unsupported = StructDef::new(4, vec![FieldDef::new("x", 0, 99)]);
        let mut script = Script::load_memory("unsupported", b"{ x 1 }").expect("load");
        let mut buffer = vec![0_u8; 4];
        let error =
            read_structure(&mut script, &unsupported, &mut buffer).expect_err("unsupported type");
        assert!(
            error.message.contains("unsupported field type"),
            "message was {}",
            error.message
        );

        let tiny = StructDef::new(0, vec![FieldDef::new("x", 0, FT_CHAR)]);
        let mut script = Script::load_memory("tiny", b"{ x 1 }").expect("load");
        let mut buffer = Vec::new();
        let error = read_structure(&mut script, &tiny, &mut buffer).expect_err("tiny buffer");
        assert!(
            error.message.contains("exceeds structure size"),
            "message was {}",
            error.message
        );
    }

    #[test]
    fn write_indent_write_float_and_simple_structure_format() {
        assert_eq!(write_indent(0), "", "zero indent");
        assert_eq!(write_indent(1), "\t", "one indent");
        assert_eq!(write_indent(3), "\t\t\t", "three indents");

        assert_eq!(write_float(1.0), "1", "integer-valued float");
        assert_eq!(write_float(1.5), "1.5", "one decimal");
        assert_eq!(write_float(0.0), "0", "zero");
        assert_eq!(write_float(-3.0), "-3", "negative integer");
        assert_eq!(write_float(-0.5), "-0.5", "negative fraction");
        assert_eq!(write_float(12.34), "12.34", "two decimals");
        assert_eq!(write_float(100.0), "100", "hundred");
        assert_eq!(write_float(f32::NAN), "nan", "nan");
        assert_eq!(write_float(f32::INFINITY), "inf", "infinity");

        let def = StructDef::new(
            101,
            vec![
                FieldDef::new("c", 0, FT_CHAR),
                FieldDef::new("i", 1, FT_INT),
                FieldDef::new("f", 5, FT_FLOAT),
                FieldDef::new("s", 9, FT_STRING),
                FieldDef::array("arr", 89, FT_INT, 3),
            ],
        );
        let mut buffer = vec![0_u8; 101];
        buffer[0] = 65;
        put_i32(&mut buffer, 1, -42);
        put_f32(&mut buffer, 5, 1.5);
        buffer[9..11].copy_from_slice(b"hi");
        put_i32(&mut buffer, 89, 1);
        put_i32(&mut buffer, 93, 2);
        put_i32(&mut buffer, 97, 3);

        let output = write_structure(&def, &buffer).expect("write structure");
        let expected =
            "{\r\n\tc\t65\r\n\ti\t-42\r\n\tf\t1.5\r\n\ts\t\"hi\"\r\n\tarr\t{1,2,3}\r\n}\r\n";
        assert_eq!(output, expected, "exact written structure");

        let indented = write_struct_with_indent(&def, &buffer, 1).expect("write indent");
        let expected_indented = "\t{\r\n\t\tc\t65\r\n\t\ti\t-42\r\n\t\tf\t1.5\r\n\t\ts\t\"hi\"\r\n\t\tarr\t{1,2,3}\r\n\t}\r\n";
        assert_eq!(indented, expected_indented, "exact indented structure");
    }

    #[test]
    fn write_nested_unsigned_formatting_and_round_trip() {
        let def = big_def();
        let mut script = Script::load_memory("big", BIG_SCRIPT.as_bytes()).expect("load");
        let mut buffer = vec![0_u8; def.size];
        read_structure(&mut script, &def, &mut buffer).expect("read big");

        let written = write_structure(&def, &buffer).expect("write big");
        assert!(
            written.starts_with("{\r\n\tletter\t65\r\n"),
            "start formatting"
        );
        assert!(
            written.contains("\tuchar\t200\r\n"),
            "unsigned char formatted as 200: {written}"
        );
        assert!(
            written.contains("\tucount\t50000\r\n"),
            "unsigned int formatted as 50000"
        );
        assert!(written.contains("\tspeed\t3.5\r\n"), "float formatting");
        assert!(
            written.contains("\trange\t7.25\r\n"),
            "bounded float formatting"
        );
        assert!(written.contains("\tlevel\t3\r\n"), "bounded int formatting");
        assert!(
            written.contains("\tname\t\"soldier\"\r\n"),
            "string formatting"
        );
        assert!(
            written.contains("\tmins\t{1,2.5,-3}\r\n"),
            "float array formatting"
        );
        assert!(
            written.contains("\tflags\t{1,2,250,255}\r\n"),
            "unsigned char array formatting"
        );
        assert!(
            written.contains("\tnested\t\t{\r\n\t\tx\t90\r\n\t\ty\t1234\r\n\t}\r\n\r\n"),
            "nested struct formatting: {written}"
        );
        assert!(written.ends_with("}\r\n"), "closing formatting");

        let mut script2 =
            Script::load_memory("roundtrip", written.as_bytes()).expect("load roundtrip");
        let mut buffer2 = vec![0_u8; def.size];
        read_structure(&mut script2, &def, &mut buffer2).expect("read roundtrip");
        assert_eq!(buffer2, buffer, "write/read round trip bytes");
    }

    #[test]
    fn writer_errors_missing_substruct_unsupported_type_and_bounds() {
        let buffer = [0_u8; 1];
        let missing_sub = StructDef::new(8, vec![FieldDef::new("bad", 0, FT_STRUCT)]);
        let error = write_structure(&missing_sub, &buffer).expect_err("missing substruct");
        assert!(
            error.message.contains("BUG: no sub structure defined")
                || error.message.contains("exceeds structure size"),
            "message was {}",
            error.message
        );

        let unsupported = StructDef::new(4, vec![FieldDef::new("x", 0, 99)]);
        let buffer4 = [0_u8; 4];
        let error = write_structure(&unsupported, &buffer4).expect_err("unsupported writer type");
        assert!(
            error.message.contains("unsupported field type"),
            "message was {}",
            error.message
        );

        let out_of_bounds = StructDef::new(1, vec![FieldDef::new("c", 1, FT_CHAR)]);
        let error = write_structure(&out_of_bounds, &buffer).expect_err("writer bounds error");
        assert!(
            error.message.contains("exceeds structure size"),
            "message was {}",
            error.message
        );
    }
}
