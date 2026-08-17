# `#[xml(...)]` attributes

`xml` is a derive helper attribute, not an attribute macro that you import.
Put it on a struct, enum, variant, or field.
Each item in `#[xml(...)]` is a key, for example `attribute` or `rename = "id"`.
Separate keys with commas: `#[xml(attribute, rename = "id")]`.
An unknown, incomplete, or contradictory key causes a compile error.

Six derives accept the attribute, and all of them use the same keys.
Import the derives and their traits from `exemel::serialization`.
Each derive requires the Exemel features in this table:

| Derive | Purpose | Features |
| --- | --- | --- |
| `ToXmlElement` | Write a value to a document element or a string | `derive`, `readwrite-dom` |
| `FromXmlElement` | Read an owned value from a document element or a string | `derive`, `dom` |
| `ToXmlEvents` | Write a value as XML events | `derive` |
| `FromXmlEvents` | Read an owned value from XML events | `derive` |
| `FromXmlElementBorrowed` | Read a value that borrows from a document | `derive`, `dom` |
| `FromXmlEventsBorrowed` | Read a value that borrows from event text | `derive` |

The `from_xml` helpers also require `readwrite-dom` or `readonly-dom` to store the parsed document.
None of these features requires `std`.

## Examples

The `exemel` crate has examples of the derives that compile and run as tests.
The [survey of the derive macros](https://docs.rs/exemel/latest/exemel/serialization/index.html#derive-macros) shows attributes, renamed fields, optional and repeated fields, namespaces, and direct text.
The same section shows ordinary and `untagged` enums, a `read_with` hook, and a `try_from` conversion.
The [derive examples](https://docs.rs/exemel/latest/exemel/serialization/index.html#derive-examples) show each derive, borrowed fields, custom scalars, and nested elements.

Without an `#[xml(...)]` attribute, a field maps to a child element with the same name.
`Option<T>` makes an element or attribute optional, and `Vec<T>` maps to repeated child elements.
Some element types use scalar conversion by default.
These types are `String`, `str`, `bool`, `char`, the primitive integers and floats, and generic type parameters.
Scalar conversion uses `exemel::serialization::ToXmlValue` to write and `exemel::serialization::FromXmlValue` to read.
Other element types use the element or event mapping traits for the selected mode.

## Container keys

Put these keys on a struct or an enum.
The keys that select an enum representation are in the section about enums.

| Key | Effect |
| --- | --- |
| `rename = "name"` | Set the local name of the root element on output, and require that name on input. Without this key, the caller selects the output name, and input accepts any root local name. |
| `rename(read = "a", write = "b")` | Set separate root names for input and output. `deserialize` and `serialize` are aliases for `read` and `write`. |
| `namespace = "uri"` | Set the root namespace URI on output, and require it on input. |
| `prefix = "p"` | Use `p` as the root namespace prefix on output. It requires `namespace`. Input matches the namespace URI, not the prefix. |
| `deny_unknown` | On input, reject unknown child elements and attributes. Without this key, input ignores them. It has no effect on output. |
| `transparent` | Map a struct with exactly one field through that field, without an extra element. |
| `default` or `default = "function"` | On input, supply missing fields from one container default value. `default` calls `Default::default`, and the other form calls a function with no arguments. |
| `rename_all = "rule"` | Apply a naming rule to fields and variants that have no explicit name. |
| `bound(read = "...", write = "...")` | Replace the inferred trait bounds for each direction. `deserialize` and `serialize` are aliases for `read` and `write`. |
| `from = "Type"` | Read `Type`, and convert it with `From<Type>`. |
| `try_from = "Type"` | Read `Type`, and convert it with `TryFrom<Type>`. |
| `into = "Type"` | Convert `&Self` into `Type`, and write `Type`. |
| `remote = "Type"` | Generate adapter functions for an external type from this local struct. |
| `crate = "path"` | Set the Exemel crate root used by generated code. `crate_path` is an alias. |

Without `crate`, generated code uses `::exemel`. If the dependency is renamed to `my_exemel`,
set `#[xml(crate = "my_exemel")]`. A custom facade must provide the `dom`, `model`,
and `serialization` modules expected by the selected derives.
A container cannot have both `from` and `try_from`.

A unit struct requires an empty element that is present.
A tuple struct with one field maps through its field without an extra element.
Use `transparent` for the same representation with one named field.
These wrappers keep the name that the caller selects and share the enclosing mapping limits.
A transparent mapping cannot use `deny_unknown`.

A tuple struct with two or more fields uses ordered `item` children inside the element that the caller names.
The derives support any number of fields and reject missing or extra items.
Fields of a tuple struct or a transparent struct cannot have `#[xml(...)]` attributes.
To change the representation of such a field, configure the inner type or use `serialization::Scalar<T>`.

## Field keys

Put these keys on a field of a struct or an enum variant.

| Key | Effect |
| --- | --- |
| `attribute` | Map the field to an XML attribute instead of a child element. |
| `text` | Map the field to the direct text of the element. Input joins the direct text across child nodes. |
| `rename = "name"` | Use this local name instead of the Rust field name. |
| `rename(read = "a", write = "b")` | Use separate names for input and output. `deserialize` and `serialize` are aliases for `read` and `write`. |
| `alias = "name"` | Accept one more name on input. Repeat the key to add more names. |
| `namespace = "uri"` | Match this namespace URI on input, and use it on output. A field does not inherit the namespace of the container. |
| `prefix = "p"` | Use `p` as the namespace prefix on output. It requires `namespace`. Input matches the URI, not the prefix. Without this key, the writer selects a prefix for a namespaced field. |
| `nested` | Use the element or event mapping of the type for a child element. |
| `scalar` | Use `ToXmlValue` and `FromXmlValue` for a child element. |
| `default` or `default = "function"` | On input, use `Default::default` or the function when the field is absent. |
| `skip` | Ignore the field on input and on output. |
| `skip_read` | Ignore the field on input. `skip_deserializing` is an alias. |
| `skip_write` | Ignore the field on output. `skip_serializing` is an alias. |
| `skip_if = "predicate"` | Omit the field on output when the predicate returns `true`. `skip_serializing_if` is an alias. |
| `read_with = "function"` | Parse scalar text with a function. `deserialize_with` is an alias. |
| `write_with = "function"` | Format a scalar value with a function. `serialize_with` is an alias. |
| `with = "module"` | Use `module::read` and `module::write` as the scalar hooks. |
| `adapter = "module"` | Map the whole field with the functions of an adapter module. |
| `non_replayable` | Mark a field that uses a stateful adapter. Untagged enums reject it. |
| `borrow` | Borrow the field from the input in a borrowed derive. |
| `getter = "path"` | In a `remote` schema, read a private field through a function. |
| `flatten` | Put the fields of another value in this element without a wrapper. |
| `catch_all = "category"` | Capture unknown `attributes`, `children`, or `text`. |

`nested` and `scalar` affect only child elements.
Attributes and direct text always use scalar conversion.
A field that is not a `Vec<T>` requires exactly one value, unless its type is `Option<T>`.
`Vec<T>` works for child elements, but not for attributes or direct text.
Custom scalar types must implement `exemel::serialization::ToXmlValue` and `exemel::serialization::FromXmlValue`.
An implementation of `Display` and `FromStr` alone is not sufficient for these derives.

Explicit `rename`, `alias`, and `prefix` values must be XML non-colonized names (`NCNames`).
A field cannot be both `attribute` and `text`, or both `nested` and `scalar`.
At most one field can have `text`.
Text fields cannot have `rename`, `namespace`, or `prefix`.
All derives reject an optional text field, because XML cannot distinguish empty text from absent text.
`Option<Vec<T>>` is an error, because it cannot distinguish an absent collection from an empty collection.

The derives reject the `xmlns` prefix, an empty namespace URI, and the `xmlns` namespace URI.
The `xml` prefix requires the XML namespace URI.
The XML namespace URI requires the `xml` prefix.

On output, an optional field omits `None`.
A present empty string represents `Some("")`.
An element with `xsi:nil="true"` or `xsi:nil="1"` represents an explicit null.
The namespace URI of `xsi:nil` must be `http://www.w3.org/2001/XMLSchema-instance`, and the prefix does not affect matching.
Required values reject null, and null elements reject text and child elements.
The `xsi:nil` attribute is reserved for this mapping, so an ordinary field cannot map to it.

Root `Option` values and null collection entries use the same null marker.
An `Option` keeps the root-name overrides of its inner type.
Subtree mappings still use the names that the caller selects.
Each additional nested `Option` layer uses a `some` child for its present value.
Thus `None`, `Some(None)`, and `Some(Some(""))` stay distinct.

Root `Vec`, `VecDeque`, and `LinkedList` values use a wrapper element with ordered `item` children.
Output slices use the same representation.
Each nested collection keeps its own wrapper, including an empty collection.

Use `serialization::Sequence<C>` for an explicit collection wrapper in a named field.
To distinguish an absent collection from a present empty collection, use `Option<Sequence<Vec<T>>>`.
Implement `serialization::ItemName` and call `with_item_name` to set the item name, namespace, and output prefix.
Ordinary `Vec<T>` fields keep their representation as repeated sibling elements.

Arrays of all lengths, including zero, use exactly that number of `item` children.
Ordinary tuples with 1 to 16 positions use the same representation.
Each position keeps its own value type, including collections and nullable values.

`BTreeMap` and `HashMap` use `entry` children with separate `key` and `value` elements.
Map keys can contain structured values.
Input rejects duplicate map keys and does not replace their values.
`serialization::AttributeMap<M>` puts each scalar map key in a `key` attribute instead.
Its values still use `value` children, and they can be structured values.

`BTreeSet` and `HashSet` use `item` children and collapse equal values.
Input limits count every set item, including duplicates.
Hash collections require `std`.
Output keeps the iteration order of each collection and does not sort hash collections.

## Document element methods

`append_xml_element(&mut parent, name)` appends an element to a mutable parent view.
The parent is a `NodeMut` that borrows its document, and `name` is a borrowed `exemel::model::XmlName`.
The method returns `Result<ElementMut<'_>, serialization::Error>` and rejects a parent that cannot contain elements.
On failure, the content that the method already appended stays in the document.
The result borrows only the parent.
Edit the appended element through it, or call `into_handle()` to keep its identity.

Use `to_xml_document(root)` to construct a document.
`to_xml_element_string(root)` writes the element directly to a `String`.
These methods and their `_with_limits` forms accept a borrowed `XmlName` root.
Each `ROOT_*` component that is not `None` overrides only that component of the supplied name.
Use `write_xml_element(name, &mut output)` to append XML to a `String` that you own.
The string methods return formatting errors and do not build a document tree.

`FromXmlElement::from_xml_element` reads one `ElementRef`.
This element view borrows a `Document`, a `ReadOnlyDocument`, or another navigator, and the method does not copy the source.
Use `from_xml` to parse a string into the mapped type.
Both methods return `serialization::Error`.
The error keeps the original source and the path of field names and collection indexes.

Only the `from_xml` methods compare the root element with the root name and namespace of the container.
Nested mappings use the name and namespace of the field instead.
`from_xml_element` does not apply the root name of the container.

## Event methods

The event derives need only the `derive` feature.
`FromXmlEvents::decoder()` creates a decoder that accepts one event at a time.
Pass each borrowed `XmlEvent` to `decoder.push`.
The event gives access to its names, so applications do not manage a name table.
The decoder processes each event before `push` returns, and it does not keep input events.

Empty byte chunks do not finish a document.
Drain `ByteReader::finish` before you call `decoder.finish()`.
To keep the original error of a source failure, call `decoder.fail(error)`.

`ToXmlEvents::encoder(XmlName)` borrows the Rust value and creates each event when you ask for it.
Each `next_event()` call returns an event frame that gives access to its names.
Drain `EventWriter::push(&frame)` before you advance the encoder, even when the operation produces no chunks.
Push operations return full chunks and keep partial output between events.
After the encoder ends, call `EventWriter::finish` and collect its optional final chunk.
Use `EventWriter::flush` to get partial output before the document is complete.

Scalar formatting errors stay explicit errors.
The encoder does not collect a whole document before it returns events.

`element_decoder()` and `element_encoder(XmlName)` operate on one subtree without document markers.
They ignore container root overrides and use the element name of the parent field.
Document decoders compare the root with the container root name and the root namespace.

`FromXmlEvents::from_events` decodes complete documents from pull readers.
`FromXmlEvents::read_element` decodes one open subtree.
`ToXmlEvents` provides `to_bytes`, `to_xml_string`, `to_chunks`, and `to_writer` for mapped values.
Blocking I/O requires `std`.

`serialization::Records::from_reader` returns direct-child records one at a time, and it requires `std`.
The iterator also returns errors in the input after the last record that you read.
To get those errors, iterate to `None` or call `finish`.
Decoding a whole document into a `Vec` requires memory for that Rust value.

The complete-document helpers take `ReadOptions` or `WriteOptions` for parser or writer configuration and mapping limits.
Output methods borrow the value and take a `model::XmlName` root first.
Each derived `ROOT_*` component that is not `None` overrides the matching supplied component.
The other components come from the supplied root.
Complete-document output rejects fragment mode before it processes the value.

The four owned mapping traits use `serialization::Error` and `serialization::Limits`.
Methods with a `_with_limits` suffix accept limits for one operation.
Nested mappings share these limits through `serialization::Context`.
`serialization::Records::with_limits` gives each record its own mapping budget.
Mapping limits do not replace the limits of the XML reader.

Manual DOM implementations provide the methods with a `_with_context` suffix.
Manual event states and sources receive `&mut Context` as their final argument.
They must apply the limits before they allocate mapped values.
The event sessions enforce nesting rules and scalar-size limits before input reaches a state.
The output session rejects invalid events before they reach the caller.

## Enums and explicit tags

An ordinary enum uses one child element, named for the variant, inside the element that the caller selects.
Unit, newtype, tuple, and named variants use the same payload rules as structs.
For example, `State::Ready` produces `<state><Ready/></state>`.
`Result<T, E>` uses `Ok` and `Err` children.
Input requires exactly one child and returns `Error::UnknownVariant` for an unknown name.
An enum must have at least one variant, and it cannot use `transparent`.

These container keys select an enum representation:

| Key | Effect |
| --- | --- |
| `tag = "name"` | Identify the variant with an attribute on the payload element. |
| `content = "name"` | Put the payload in a separate child with this name. It requires `tag`, and the two names must differ. |
| `tag_child` | Use a child element for the tag instead of an attribute. It requires `tag`. |
| `late_tag` | Accept a child tag after the payload. It requires `tag_child`. |
| `untagged` | Select the first variant that reads successfully, in declaration order. It cannot occur with `tag`. |

The `tag` and `content` names must be `NCNames`.
Internal child tags support named and unit payloads.
Adjacent tags, with a separate payload child, support every payload shape.
A known collision between a tag and a field name causes a compile error.

These keys go on a variant:

| Key | Effect |
| --- | --- |
| `other` | Accept unknown variant names on input. At most one variant can have this key, and it must be a unit variant. |
| `rename = "name"` or `rename(read = "a", write = "b")` | Use a different variant name, or separate names for input and output. |
| `alias = "name"` | Accept one more variant name on input. |
| `namespace = "uri"` | Put the variant name in this namespace. |
| `prefix = "p"` | Use `p` as the prefix of the variant name on output. |
| `skip`, `skip_read`, or `skip_write` | Exclude the variant in both directions, on input, or on output. |
| `non_replayable` | Mark a variant that uses a stateful adapter. Untagged enums reject it. |

A variant attribute accepts every field key, but the derive uses only the keys in this table for the variant.
Variant names and aliases must be unique.
When input selects a skipped variant, the derive returns an error and does not try another variant.

Child tags must come before the payload.
With `late_tag`, input keeps a copy of one subtree, under the `Limits::buffered_bytes` limit.
Normal tags do not buffer a tree.
Variant namespaces use pairs of URI and local name.
Attribute and child discriminator values use `{uri}name` for namespaced variants.
Output prefixes do not affect input matching.

An `untagged` enum also buffers one subtree under the same byte limit.
A resource-limit failure stops the selection immediately.
When no variant succeeds, `Error::NoMatchingVariant` keeps at most four candidate errors in declaration order and summarizes nested untagged enum failures.
Mark stateful adapters with `non_replayable`, so that untagged enums reject them.

## Defaults, skips, names, and bounds

Use field `default` for `Default::default`, or `default = "function"` for a function with no arguments.
A container default constructs one default value and supplies its missing fields.
Defaults apply only when the input is absent.
Malformed values and explicit nulls do not become defaults.
A field with `skip_read` uses its own default, the container default, or `Default`, in that order.

`skip` has the effect of `skip_read` and `skip_write` together.
The `skip_if` predicate receives a shared reference to the field.
Skipped fields do not need mapping trait implementations.

Aliases use the namespace URI of the field or variant.
Aliases and primary names share duplicate detection.
On input, a scalar element field without a namespace also accepts an attribute with the same name.
An attribute fallback and a child element cannot both supply the same field.

Container `rename_all` accepts `lowercase`, `UPPERCASE`, `snake_case`, and `SCREAMING_SNAKE_CASE`.
It also accepts `kebab-case`, `SCREAMING-KEBAB-CASE`, `PascalCase`, and `camelCase`.
Explicit names take precedence over the rule, and the rule does not apply to text fields.
Input and output each reject their own known name collisions.
Namespace prefixes are choices for output only.

The derives infer bounds from active scalar and nested fields.
`bound(read = "T: ReadTrait", write = "T: WriteTrait")` replaces the inferred bounds for each direction.
An empty string removes the inferred mapping bounds for that direction.
The `where` clauses of the type stay in place.
The bounds that default construction requires also stay in place.
The generated code supports const generic parameters and an `exemel` dependency under a different name.

## Flattened fields and unknown content

Flattening puts the fields of another value in the current element without a wrapper.
Use `#[xml(flatten)]` on a named struct field whose type derives the selected mapping traits.
Nested flattening, aliases, defaults, directional skips, and conditional omission use the same field rules.
A flattened field with `default` uses its default only when none of its names occurs.
Container default functions run one time, even when several flattened fields need defaults.
A struct with a `flatten` or `catch_all` field cannot use `transparent`.

Flattened `BTreeMap` and `HashMap` values use their map keys as child element names.
Their value types use ordinary element mappings.
String map keys accept only names without a namespace.
Use `serialization::OwnedName` map keys to keep namespace URIs and output prefixes.
Hash maps require `std` and keep their iteration order.

Known fields claim content before a map or catch-all destination.
An expanded name is a pair of a namespace URI and a local name.
Each expanded name has one destination.
The compiler rejects static name collisions and more than one catch-all destination for the same category.
Input rejects duplicate map keys.
Output rejects dynamic collisions with known field names and conflicting namespace prefixes.

`deny_unknown` rejects content only after known fields and catch-all destinations claim their content.
This rule also applies when a flattened struct has `deny_unknown`.
A `flatten` or `catch_all` field cannot also have `attribute`, `text`, `rename`, `namespace`, `prefix`, `alias`, `adapter`, `read_with`, or `write_with`.

Use these capture fields for content that no other field claims:

| Key | Field type | Captured content |
| --- | --- | --- |
| `catch_all = "attributes"` | `serialization::UnknownAttributes` | Expanded names and values, under the byte and collection limits |
| `catch_all = "children"` | `serialization::UnknownChildren` | Each subtree in a `BufferedElement`, under the buffer limit |
| `catch_all = "text"` | `serialization::UnknownText` | Direct text, joined under the scalar-byte limit |

Any other `catch_all` value causes a compile error.
Separate category captures do not keep the order between text and child elements.
Use `MixedContent` to keep that order, and to keep comments or processing instructions when you ask for them.
Ordinary flattened structs and maps do not buffer subtrees.
The borrowed derives reject `flatten` and `catch_all`, so borrowed flattening requires a manual lifetime-aware mapping.

## Hooks, conversions, and remote adapters

A scalar `read_with = "function"` receives `&str` and returns `Result<T, E>`.
A scalar `write_with = "function"` receives `&T` and returns `Result<impl Display, E>`.
`with = "module"` selects the pair of functions `module::read` and `module::write`.
`Error::custom` keeps the original source of a hook error.
Thus `E` must implement `core::error::Error + Send + Sync + 'static`.
Scalar hooks are synchronous and share the enclosing scalar-byte limit.

`adapter = "module"` maps a whole field one event at a time.
The module supplies `from_element`, `element_state`, `append_element`, `write_element`, and `element_source`.
Their arguments match the corresponding methods of the mapping traits.
Their state and source use `serialization::ElementState` and `serialization::EventSource`.
The module needs only the functions that the selected derives call.

An adapter requires an element field.
It cannot occur with `scalar`, `read_with`, or `write_with`.
Adapters do not consume readers or resolve resource requests.

Container `from = "Type"` reads `Type` and calls `From<Type>`.
`try_from = "Type"` uses a fallible conversion and keeps the original error source.
Container `into = "Type"` converts `&Self`, not a clone of `Self`.
Both output derives require `for<'a> &'a Self: Into<Type>`.
With `into = "&str"`, the converted reference borrows from `self`.

For event output, `Type` must implement `serialization::IntoXmlEvents`.
A reference to a `ToXmlEvents` type implements this trait.
An owned conversion target implements it, so that the event source of the target can own the converted value.

`remote = "external::Type"` on a local struct schema generates adapter functions for the external type.
Input constructs the schema and calls `TryFrom<Schema>` for the external type.
An ordinary `From<Schema>` implementation also satisfies this bound.
The conversion error must implement `core::error::Error + Send + Sync + 'static`.
Output reads the fields of the external value without cloning them.
For a private field, `getter = "path"` names a function that returns a shared reference to the field.

Use the schema as an `adapter` on another field, without implementing foreign traits.
The `remote` key requires a struct.
Remote schemas cannot use `flatten` or `catch_all` fields.

## Borrowed input

`FromXmlElementBorrowed` and `FromXmlEventsBorrowed` decode named structs and newtypes with source lifetimes.
Mark borrowed named fields with `#[xml(borrow)]`.
A reference field without `borrow` causes a compile error.
Borrowed attributes and text accept `&str`, `&[u8]`, and `Cow`.
Borrowed child elements use the lifetime-aware mapping traits.

Unmarked fields use owned mappings.
They can use scalar read hooks or adapter modules.
Do not combine `borrow` with `read_with` or `adapter`.
For a custom borrowed value, implement a borrowed mapping trait.
Defaults, aliases, scalar attribute fallbacks, duplicate detection, and `deny_unknown` also apply to the borrowed derives.
Joined or owned text produces an owned `Cow` and cannot fill a borrowed reference.

A result cannot outlive its document or the borrowed event text.
The event reference itself stays temporary.
Fields can have separate lifetimes that are shorter than the source lifetime.
Recursive borrowed children through `Box`, `Rc`, and `Arc` keep this behavior, where the target supports `Arc`.
Only text stored as `XmlText::Borrowed` can appear in a borrowed result.
Helpers that parse a temporary document return owned values instead.

The owned input derives reject reference field types.
Use an owned type such as `String` in these derives.
Use a borrowed derive to keep references into the input.

## Event mapping with a runtime root name

Use the complete-document helpers when you do not need to handle individual events.
`XmlName` borrows its strings, so keep them alive until serialization finishes.
Without a root `rename`, one type can use different root names.

See the [runtime root-name example](https://docs.rs/exemel/latest/exemel/serialization/index.html#event-mapping-with-a-runtime-root-name).

## A custom scalar field

Implement both scalar traits to control how one value reads and writes text.
Use `ParseValueError::custom` when the input breaks a rule for your type.
The mapping error keeps that scalar error and the field path.

See the [custom scalar example](https://docs.rs/exemel/latest/exemel/serialization/index.html#a-custom-scalar-field).

## Nested elements and namespaces

Field namespaces do not inherit the root namespace.
In the example, the `customer` root uses `urn:customers`, and its `address`, `city`, and `active` children have no namespace.
`deny_unknown` rejects attributes or child elements without a field mapping.

See the [nested namespace example](https://docs.rs/exemel/latest/exemel/serialization/index.html#nested-elements-and-namespaces).
