//! Offline reference for Vyper v0.4.3. See vyper/builtins/functions.py,
//! semantics/environment.py and semantics/types/primitives.py at that tag.
//! Descriptions say so when something needs v0.5.
//! Generic signatures summarize the compiler's argument-dependent types.

use crate::hover::Documentation;

type Text = &'static str;
type Member = (Text, Text, Text);

pub enum Builtin<'a> {
    Function(Text, Text),
    Environment(&'static [Member]),
    Property(&'a str, &'static Member),
    Constant(Text),
}

// Keep completion labels and hover lookup in one catalog, including aliases.
macro_rules! catalog {
    ($labels:ident, $lookup:ident, $ty:ty; $($($name:literal)|+ => $docs:expr),* $(,)?) => {
        pub const $labels: &[&str] = &[$($($name,)+)*];

        fn $lookup(name: &str) -> Option<$ty> {
            match name {
                $($($name)|+ => Some($docs),)*
                _ => None,
            }
        }
    };
}

pub fn function(name: &str) -> Option<Builtin<'static>> {
    let (signature, description) = function_docs(name)?;
    Some(Builtin::Function(signature, description))
}

catalog! {
    FUNCTIONS, function_docs, (Text, Text);
        "len" => (
            "(b: String | Bytes | DynArray) -> uint256",
            "Returns the current byte length of a string or byte sequence, or the element count of a dynamic array.",
        ),
        "convert" => (
            "(value, target_type: T) -> T",
            "Converts a value to the specified type. Numeric conversions check that the result fits.",
        ),
        "empty" => ("(T) -> T", "Returns the default zero value of type T."),
        "range" => (
            "([start,] stop, bound=...)",
            "Produces integers for a for loop, excluding stop. The default start is zero. Use a constant bound for a runtime iteration count.",
        ),
        "slice" => (
            "(b: Bytes | bytes32 | String, start: uint256, length: uint256) -> Bytes | String",
            "Copies length bytes from start. A string input produces a string. Out-of-bounds slices revert.",
        ),
        "concat" => (
            "(a, b, ...) -> Bytes | String",
            "Joins two or more strings or byte sequences. The two categories cannot be mixed.",
        ),
        "extract32" => (
            "(b: Bytes, start: unsigned integer, output_type=bytes32) -> output_type",
            "Reads 32 bytes at a byte offset as bytes32, an integer or an address.",
        ),
        "uint2str" => (
            "(x: unsigned integer) -> String",
            "Formats an unsigned integer in base ten. The string bound depends on the integer width.",
        ),
        "as_wei_value" => (
            "(value: integer | decimal, unit: String) -> uint256",
            "Converts an amount in the named denomination, such as \"ether\" or \"gwei\", to wei.",
        ),
        "abi_encode" | "_abi_encode" => (
            "(*args, ensure_tuple=True, method_id=...) -> Bytes",
            "ABI-encodes values. Optionally prepend a four-byte selector. Set ensure_tuple=False to encode a single argument directly.",
        ),
        "abi_decode" | "_abi_decode" => (
            "(data: Bytes, output_type: T, unwrap_tuple=True) -> T",
            "Decodes ABI data as T. By default a single return value is unwrapped from its ABI tuple.",
        ),
        "method_id" => (
            "(signature: String, output_type=Bytes[4]) -> Bytes[4] | bytes4",
            "Computes the four-byte selector of a literal function signature at compile time.",
        ),
        "keccak256" => (
            "(value: Bytes | bytes32 | String) -> bytes32",
            "Computes the Ethereum Keccak-256 digest.",
        ),
        "sha256" => (
            "(value: Bytes | bytes32 | String) -> bytes32",
            "Computes the SHA-256 digest.",
        ),
        "ecrecover" => (
            "(hash: bytes32, v: uint256 | uint8, r: uint256 | bytes32, s: uint256 | bytes32) -> address",
            "Recovers the signing address from a message hash and signature. Returns the zero address on failure.",
        ),
        "ecadd" => (
            "(a: uint256[2], b: uint256[2]) -> uint256[2]",
            "Adds two alt_bn128 elliptic curve points.",
        ),
        "ecmul" => (
            "(point: uint256[2], scalar: uint256) -> uint256[2]",
            "Multiplies an alt_bn128 elliptic curve point by a scalar.",
        ),
        "abs" => (
            "(value: int256) -> int256",
            "Returns the absolute value. The minimum int256 cannot be negated and reverts.",
        ),
        "ceil" => (
            "(value: decimal) -> int256",
            "Rounds toward positive infinity.",
        ),
        "floor" => (
            "(value: decimal) -> int256",
            "Rounds toward negative infinity.",
        ),
        "epsilon" => (
            "(decimal) -> decimal",
            "Returns the smallest positive decimal step, 0.0000000001.",
        ),
        "sqrt" => (
            "(d: decimal) -> decimal",
            "Returns the square root of a nonnegative decimal.",
        ),
        "isqrt" => (
            "(d: uint256) -> uint256",
            "Returns the integer square root, rounded down.",
        ),
        "max" => (
            "(a: T, b: T) -> T",
            "Returns the larger of two values of the same numeric type.",
        ),
        "min" => (
            "(a: T, b: T) -> T",
            "Returns the smaller of two values of the same numeric type.",
        ),
        "max_value" => (
            "(T) -> T",
            "Returns the largest representable value of numeric type T at compile time.",
        ),
        "min_value" => (
            "(T) -> T",
            "Returns the smallest representable value of numeric type T at compile time.",
        ),
        "pow_mod256" => (
            "(a: uint256, b: uint256) -> uint256",
            "Computes a raised to b modulo 2**256.",
        ),
        "uint256_addmod" => (
            "(a: uint256, b: uint256, c: uint256) -> uint256",
            "Computes (a + b) modulo c without intermediate overflow. A zero modulus reverts.",
        ),
        "uint256_mulmod" => (
            "(a: uint256, b: uint256, c: uint256) -> uint256",
            "Computes (a * b) modulo c without intermediate overflow. A zero modulus reverts.",
        ),
        "unsafe_add" => (
            "(a: T, b: T) -> T",
            "Adds integers of the same type with wrapping overflow.",
        ),
        "unsafe_sub" => (
            "(a: T, b: T) -> T",
            "Subtracts integers of the same type with wrapping underflow or overflow.",
        ),
        "unsafe_mul" => (
            "(a: T, b: T) -> T",
            "Multiplies integers of the same type with wrapping overflow.",
        ),
        "unsafe_div" => (
            "(a: T, b: T) -> T",
            "Divides integers without overflow or zero checks. A zero divisor yields zero.",
        ),
        "shift" => (
            "(x: uint256 | int256, bits: integer) -> uint256",
            "Deprecated. A positive count shifts left and a negative count shifts right. Use << or >> instead.",
        ),
        "blockhash" => (
            "(block_num: uint256) -> bytes32",
            "Reads the hash of one of the preceding 256 blocks. The current block is excluded.",
        ),
        "blobhash" => (
            "(index: uint256) -> bytes32",
            "Reads a transaction blob's versioned hash. Returns zero for an absent index. Requires Cancun or later.",
        ),
        "raw_call" => (
            "(to: address, data: Bytes, max_outsize=0, gas=msg.gas, value=0, is_delegate_call=False, is_static_call=False, revert_on_failure=True)",
            "Makes a low-level call. Static and delegate modes are mutually exclusive.\nWith max_outsize=N > 0, returns Bytes[N]. Otherwise returns nothing. With revert_on_failure=False, returns (bool, Bytes[N]) or just bool, respectively.",
        ),
        "raw_log" => (
            "(topics: DynArray[bytes32, 4], data: bytes32 | Bytes)",
            "Emits an EVM log with up to four indexed topics and an unencoded payload.",
        ),
        "raw_revert" => (
            "(data: Bytes)",
            "Stops execution, reverts changes and returns the supplied error bytes.",
        ),
        "send" => (
            "(to: address, value: uint256, gas=0)",
            "Transfers value in wei. The optional gas argument supplies additional gas. Reverts on failure.",
        ),
        "selfdestruct" => (
            "(to: address)",
            "Deprecated. Transfers the remaining balance and halts execution. Account deletion depends on EVM rules.",
        ),
        "create_minimal_proxy_to" | "create_forwarder_to" => (
            "(target: address, value=0, salt=..., revert_on_failure=True) -> address",
            "Deploys a minimal proxy that delegates calls to target. Supplying salt selects CREATE2.",
        ),
        "create_copy_of" => (
            "(target: address, value=0, salt=..., revert_on_failure=True) -> address",
            "Deploys a copy of the target's runtime code without copying storage.",
        ),
        "create_from_blueprint" => (
            "(target: address, *args, value=0, salt=..., raw_args=False, code_offset=3, revert_on_failure=True) -> address",
            "Deploys a contract using initcode from a blueprint and the supplied constructor arguments.",
        ),
        "raw_create" => (
            "(bytecode: Bytes, *args, value=0, salt=..., revert_on_failure=True) -> address",
            "Deploys the supplied initcode with ABI-encoded constructor arguments. Supplying salt selects CREATE2.",
        ),
        "print" => (
            "(*args, hardhat_compat=False)",
            "Sends debugging output to a compatible development console.",
        ),
        "breakpoint" => ("()", "Inserts a debugger breakpoint for development use."),
}

pub fn environment(name: &str) -> Option<&'static [Member]> {
    Some(match name {
        "msg" => &[
            ("sender", "address", "Immediate caller of this contract."),
            (
                "value",
                "uint256",
                "Wei sent with this call. Requires a payable function.",
            ),
            (
                "data",
                "Bytes",
                "Raw calldata. Use inside len, slice or raw_call. A slice length must be a compile-time constant.",
            ),
            (
                "gas",
                "uint256",
                "Gas remaining at this point in execution.",
            ),
            ("mana", "uint256", "Alias for msg.gas."),
        ],
        "block" => &[
            (
                "timestamp",
                "uint256",
                "Current block timestamp in seconds since the Unix epoch.",
            ),
            ("number", "uint256", "Height of the current block."),
            (
                "coinbase",
                "address",
                "Address that receives the block's priority fees.",
            ),
            (
                "difficulty",
                "uint256",
                "Legacy block difficulty. Use block.prevrandao after the Merge.",
            ),
            (
                "prevrandao",
                "bytes32",
                "Randomness value supplied by the beacon chain.",
            ),
            ("gaslimit", "uint256", "Maximum gas allowed in this block."),
            ("basefee", "uint256", "Base fee per unit of gas in wei."),
            (
                "blobbasefee",
                "uint256",
                "Base fee per unit of blob gas in wei. Requires Cancun or later.",
            ),
            ("prevhash", "bytes32", "Hash of the preceding block."),
        ],
        "tx" => &[
            (
                "origin",
                "address",
                "Account that originated the transaction. The immediate caller is msg.sender.",
            ),
            (
                "gasprice",
                "uint256",
                "Effective transaction gas price in wei per unit of gas.",
            ),
        ],
        "chain" => &[("id", "uint256", "Chain identifier of the current network.")],
        "self" => &[
            ("balance", "uint256", "Current contract balance in wei."),
            (
                "code",
                "Bytes",
                "Runtime bytecode of this contract. Read a section with slice.",
            ),
            (
                "codehash",
                "bytes32",
                "Keccak-256 hash of the contract's runtime code.",
            ),
            (
                "codesize",
                "uint256",
                "Length of the runtime code in bytes.",
            ),
            (
                "is_contract",
                "bool",
                "True when the address has deployed code.",
            ),
        ],
        _ => return None,
    })
}

pub fn constant(name: &str) -> Option<Builtin<'static>> {
    constant_docs(name).map(Builtin::Constant)
}

catalog! {
    CONSTANTS, constant_docs, Text;
        "ZERO_ADDRESS" => "Legacy constant. Use empty(address).",
        "ZERO_BYTES32" => "Legacy constant. Use empty(bytes32).",
        "MAX_UINT256" => "Legacy constant. Use max_value(uint256).",
        "MAX_INT128" => "Legacy constant. Use max_value(int128).",
        "MIN_INT128" => "Legacy constant. Use min_value(int128).",
        "MAX_DECIMAL" => "Legacy constant. Use max_value(decimal).",
        "MIN_DECIMAL" => "Legacy constant. Use min_value(decimal).",
        "UNREACHABLE" => {
            "Marks an assertion or raise as unreachable. Failure executes the INVALID opcode."
        },
        "INF" => {
            "Bound of a Bytes, String or DynArray without a maximum length, as in DynArray[uint256, INF]. Not allowed in storage. Requires Vyper 0.5 and the experimental-codegen pragma."
        }
}

impl Builtin<'_> {
    pub fn describe(&self, name: &str) -> Documentation {
        match self {
            Self::Function(signature, description) => {
                let note = match name {
                    "_abi_encode" => "Deprecated alias. Use abi_encode instead.\n",
                    "_abi_decode" => "Deprecated alias. Use abi_decode instead.\n",
                    "create_forwarder_to" => {
                        "Deprecated alias. Use create_minimal_proxy_to instead.\n"
                    }
                    _ => "",
                };
                Documentation::builtin(
                    "function",
                    format!("{name}{signature}"),
                    format!("{note}{description}"),
                )
            }
            Self::Environment(members) => {
                let fields = members
                    .iter()
                    .map(|(field, ty, _)| format!("{name}.{field}: {ty}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let title = if name == "self" {
                    "self: address (current contract)"
                } else {
                    name
                };
                Documentation::builtin("environment", title, fields)
            }
            Self::Property(owner, (_, ty, description)) => Documentation::builtin(
                "property (read-only)",
                format!("{owner}.{name}: {ty}"),
                *description,
            ),
            Self::Constant(description) => Documentation::builtin("constant", name, *description),
        }
    }
}

pub fn type_description(name: &str) -> Option<Documentation> {
    let description = match name {
        "address" => {
            "A 20-byte account address. Members include balance, code, codehash, codesize and is_contract."
        }
        "bool" => "A Boolean value, either True or False.",
        "decimal" => {
            "Signed fixed-point number with ten decimal places. Requires decimal support in the compiler."
        }
        "String" => "String[N] stores text with a maximum encoded length of N bytes.",
        "Bytes" => "Bytes[N] stores a byte sequence of variable length up to N bytes.",
        "DynArray" => {
            "DynArray[T, N] holds up to N elements of type T. Supports append, pop and len, and extend from Vyper 0.5."
        }
        "HashMap" => {
            "HashMap[K, V] maps keys of type K to values of type V. Unset keys read as the default value of V."
        }
        _ => {
            let (prefix, width) = name.split_at(name.find(|c: char| c.is_ascii_digit())?);
            let n = width.parse::<u16>().ok()?;
            if width.starts_with('0') {
                return None;
            }
            return match prefix {
                "bytes" if n <= 32 => Some(Documentation::builtin(
                    "type",
                    name,
                    format!("Fixed-length byte sequence of size {n}."),
                )),
                "int" | "uint" if n <= 256 && n % 8 == 0 => {
                    let sign = if prefix == "int" {
                        "signed"
                    } else {
                        "unsigned"
                    };
                    Some(Documentation::builtin(
                        "type",
                        name,
                        format!(
                            "{n}-bit {sign} integer. Arithmetic checks for overflow by default."
                        ),
                    ))
                }
                _ => None,
            };
        }
    };
    Some(Documentation::builtin("type", name, description))
}

pub fn decorator(name: &str) -> Option<Documentation> {
    Some(Documentation::builtin(
        "decorator",
        format!("@{name}"),
        decorator_docs(name)?,
    ))
}

pub fn pragma(name: &str) -> Option<Text> {
    pragma_docs(name)
}

catalog! {
    PRAGMAS, pragma_docs, Text;
        "version" => "Compiler versions that accept this file. 0.4.3 means exactly that version, ^0.4.3 also allows later 0.4 releases.",
        "optimize" => "Optimizes the bytecode for gas or codesize, or not at all.",
        "evm-version" => "EVM version to generate code for. The target chain must support it.",
        "nonreentrancy" => {
            "Set to on to guard every external function and public getter with the reentrancy lock, except those marked reentrant."
        },
        "enable-decimals" => "Allows the decimal type.",
        "experimental-codegen" | "venom-experimental" => {
            "Compiles with the experimental Venom pipeline."
        },
}

catalog! {
    DECORATORS, decorator_docs, Text;
        "external" => "Exposes a function through the contract ABI.",
        "internal" => "Makes a function callable from within the contract.",
        "deploy" => "Marks the __init__ constructor, which runs during deployment.",
        "pure" => {
            "Disallows reading or modifying contract state and accessing the transaction environment."
        },
        "view" => "Allows state reads but forbids state changes.",
        "payable" => "Allows the function to receive ether and read msg.value.",
        "nonpayable" => "Rejects calls that send ether. This is the default mutability.",
        "nonreentrant" => {
            "Guards against reentry using the contract's reentrancy lock. Cannot be used on pure functions."
        },
        "raw_return" => {
            "Returns Bytes directly without ABI encoding. Only available on external functions returning Bytes[N]."
        },
        "reentrant" => "Opts out of the default guard enabled by the nonreentrancy pragma.",
        "abstract" => {
            "Declares an internal method without a body, written as `...`. A contract that initializes the module implements it with @override. Requires Vyper 0.5."
        },
        "override" => {
            "Use as @override(module). Implements an abstract method of an initialized module. Repeat it to override the same method in several modules. Requires Vyper 0.5."
        },
}
