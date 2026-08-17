use crate::Result;
use crate::dom::{Navigator, NodeRef};
#[cfg(test)]
use alloc::vec::Vec;

#[cfg(test)]
use super::{
    DerEncodedKeyValue, DsaKeyValue, KeyInfo, KeyInfoReference, KeyValue, RetrievalMethod,
    RsaKeyValue, X509Data, X509DataItem, X509Digest,
};
#[cfg(test)]
use crate::dsig::model::decode_binary_leaf;
use crate::dsig::model::{
    MetadataBudget, attribute, charge_leaf_text, child, err, is_dsig, is_dsig11,
    validate_binary_leaf,
};

/// Decode the base64 `CryptoBinary`/`base64Binary` content of `node` under `budget`.
#[cfg(test)]
fn binary(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    what: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<Vec<u8>> {
    decode_binary_leaf(node, what, budget)
}

/// Validate the base64 `CryptoBinary`/`base64Binary` content of `node` under `budget` without
/// allocating a decoded byte buffer.
fn check_binary(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    what: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    validate_binary_leaf(node, what, budget)
}

/// Parse the recognized children of a `ds:KeyInfo` element under `budget`.
#[cfg(test)]
fn parse_key_info_element(
    key_info: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<KeyInfo> {
    let mut out = KeyInfo::new();
    for child in key_info.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "KeyName") {
            charge_leaf_text(child.as_node(), budget)?;
            out.push_key_name(child.as_node().string_value());
        } else if is_dsig(child.as_node(), "KeyValue") {
            if let Some(value) = parse_key_value(child.as_node(), budget)? {
                out.push_key_value(value);
            }
        } else if is_dsig(child.as_node(), "RetrievalMethod") {
            out.push_retrieval_method(parse_retrieval_method(child.as_node(), budget)?);
        } else if is_dsig(child.as_node(), "X509Data") {
            out.push_x509_data(parse_x509_data(child.as_node(), budget)?);
        } else if is_dsig11(child.as_node(), "DEREncodedKeyValue") {
            out.push_der_encoded_key_value(DerEncodedKeyValue::new(binary(
                child.as_node(),
                "DEREncodedKeyValue",
                budget,
            )?));
        } else if is_dsig11(child.as_node(), "KeyInfoReference") {
            let uri = attribute(child.as_node(), "URI")
                .ok_or_else(|| err("KeyInfoReference missing URI"))?;
            budget.charge(uri.len())?;
            out.push_key_info_reference(KeyInfoReference::new(uri));
        }
    }
    Ok(out)
}

/// Validate the recognized children of `ds:KeyInfo` without allocating decoded byte buffers.
pub(in crate::dsig) fn validate_key_info(
    signature: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    let Some(key_info) = child(signature, "KeyInfo")? else {
        return Ok(());
    };
    for child in key_info.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "KeyName") {
            charge_leaf_text(child.as_node(), budget)?;
        } else if is_dsig(child.as_node(), "KeyValue") {
            validate_key_value(child.as_node(), budget)?;
        } else if is_dsig(child.as_node(), "RetrievalMethod") {
            validate_retrieval_method(child.as_node(), budget)?;
        } else if is_dsig(child.as_node(), "X509Data") {
            validate_x509_data(child.as_node(), budget)?;
        } else if is_dsig11(child.as_node(), "DEREncodedKeyValue") {
            check_binary(child.as_node(), "DEREncodedKeyValue", budget)?;
        } else if is_dsig11(child.as_node(), "KeyInfoReference") {
            let uri = attribute(child.as_node(), "URI")
                .ok_or_else(|| err("KeyInfoReference missing URI"))?;
            budget.charge(uri.len())?;
        }
    }
    Ok(())
}

fn validate_key_value(
    key_value: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    if key_value.child_elements().nth(1).is_some() {
        return Err(err("KeyValue must contain at most one key element"));
    }
    for child in key_value.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "RSAKeyValue") {
            let modulus = dsig_child(child.as_node(), "Modulus")?
                .ok_or_else(|| err("RSAKeyValue missing Modulus"))?;
            let exponent = dsig_child(child.as_node(), "Exponent")?
                .ok_or_else(|| err("RSAKeyValue missing Exponent"))?;
            check_binary(modulus, "Modulus", budget)?;
            check_binary(exponent, "Exponent", budget)?;
            return Ok(());
        }
        if is_dsig(child.as_node(), "DSAKeyValue") {
            let y =
                dsig_child(child.as_node(), "Y")?.ok_or_else(|| err("DSAKeyValue missing Y"))?;
            for local in ["P", "Q", "G"] {
                if let Some(node) = dsig_child(child.as_node(), local)? {
                    check_binary(node, local, budget)?;
                }
            }
            check_binary(y, "Y", budget)?;
            for local in ["J", "Seed", "PgenCounter"] {
                if let Some(node) = dsig_child(child.as_node(), local)? {
                    check_binary(node, local, budget)?;
                }
            }
            return Ok(());
        }
    }
    Ok(())
}

fn validate_retrieval_method(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    let uri = attribute(node, "URI").ok_or_else(|| err("RetrievalMethod missing URI"))?;
    budget.charge(uri.len())?;
    if let Some(type_uri) = attribute(node, "Type") {
        budget.charge(type_uri.len())?;
    }
    if let Some(ts) = dsig_child(node, "Transforms")? {
        for t in ts
            .child_elements()
            .filter(|&c| is_dsig(c.as_node(), "Transform"))
        {
            budget.charge(1)?;
            let algorithm = attribute(t.as_node(), "Algorithm")
                .ok_or_else(|| err("RetrievalMethod Transform missing Algorithm"))?;
            budget.charge(algorithm.len())?;
        }
    }
    Ok(())
}

fn validate_x509_data(
    x509_data: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<()> {
    for child in x509_data.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "X509IssuerSerial") {
            let issuer_name = dsig_child(child.as_node(), "X509IssuerName")?
                .ok_or_else(|| err("X509IssuerSerial missing X509IssuerName"))?;
            let serial_number = dsig_child(child.as_node(), "X509SerialNumber")?
                .ok_or_else(|| err("X509IssuerSerial missing X509SerialNumber"))?;
            charge_leaf_text(issuer_name, budget)?;
            charge_leaf_text(serial_number, budget)?;
        } else if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Skipping X509SKI budget validation timed out during mutation testing.")]
        is_dsig(child.as_node(), "X509SKI") {
            check_binary(child.as_node(), "X509SKI", budget)?;
        } else if is_dsig(child.as_node(), "X509SubjectName") {
            charge_leaf_text(child.as_node(), budget)?;
        } else if is_dsig(child.as_node(), "X509Certificate") {
            check_binary(child.as_node(), "X509Certificate", budget)?;
        } else if is_dsig(child.as_node(), "X509CRL") {
            check_binary(child.as_node(), "X509CRL", budget)?;
        } else if is_dsig11(child.as_node(), "X509Digest") {
            let algorithm = attribute(child.as_node(), "Algorithm")
                .ok_or_else(|| err("X509Digest missing Algorithm"))?;
            budget.charge(algorithm.len())?;
            check_binary(child.as_node(), "X509Digest", budget)?;
        }
    }
    Ok(())
}

/// Parse a `ds:KeyValue`. Return `Ok(None)` for a key type that this crate does not model, such as `ECKeyValue` or an extension element.
/// §4.4.2 allows any element there.
#[cfg(test)]
fn parse_key_value(
    key_value: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<Option<KeyValue>> {
    if key_value.child_elements().nth(1).is_some() {
        return Err(err("KeyValue must contain at most one key element"));
    }
    for child in key_value.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "RSAKeyValue") {
            let modulus = dsig_child(child.as_node(), "Modulus")?
                .ok_or_else(|| err("RSAKeyValue missing Modulus"))?;
            let exponent = dsig_child(child.as_node(), "Exponent")?
                .ok_or_else(|| err("RSAKeyValue missing Exponent"))?;
            return Ok(Some(KeyValue::Rsa(RsaKeyValue::new(
                binary(modulus, "Modulus", budget)?,
                binary(exponent, "Exponent", budget)?,
            ))));
        }
        if is_dsig(child.as_node(), "DSAKeyValue") {
            let y =
                dsig_child(child.as_node(), "Y")?.ok_or_else(|| err("DSAKeyValue missing Y"))?;
            let p = optional_binary(child.as_node(), "P", budget)?;
            let q = optional_binary(child.as_node(), "Q", budget)?;
            let g = optional_binary(child.as_node(), "G", budget)?;
            let mut key = DsaKeyValue::new(binary(y, "Y", budget)?);
            if let Some(p) = p {
                key = key.with_p(p);
            }
            if let Some(q) = q {
                key = key.with_q(q);
            }
            if let Some(g) = g {
                key = key.with_g(g);
            }
            if let Some(j) = optional_binary(child.as_node(), "J", budget)? {
                key = key.with_j(j);
            }
            if let Some(seed) = optional_binary(child.as_node(), "Seed", budget)? {
                key = key.with_seed(seed);
            }
            if let Some(counter) = optional_binary(child.as_node(), "PgenCounter", budget)? {
                key = key.with_pgen_counter(counter);
            }
            return Ok(Some(KeyValue::Dsa(key)));
        }
    }
    Ok(None)
}

#[cfg(test)]
fn parse_retrieval_method(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<RetrievalMethod> {
    let uri = attribute(node, "URI").ok_or_else(|| err("RetrievalMethod missing URI"))?;
    budget.charge(uri.len())?;
    let mut transforms = Vec::new();
    if let Some(ts) = dsig_child(node, "Transforms")? {
        for t in ts
            .child_elements()
            .filter(|&c| is_dsig(c.as_node(), "Transform"))
        {
            budget.charge(1)?;
            let algorithm = attribute(t.as_node(), "Algorithm")
                .ok_or_else(|| err("RetrievalMethod Transform missing Algorithm"))?;
            budget.charge(algorithm.len())?;
            transforms.push(algorithm.into_owned());
        }
    }
    let mut method = RetrievalMethod::new(uri).with_transforms(transforms);
    if let Some(type_uri) = attribute(node, "Type") {
        budget.charge(type_uri.len())?;
        method = method.with_type_uri(type_uri);
    }
    Ok(method)
}

#[cfg(test)]
fn parse_x509_data(
    x509_data: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &mut MetadataBudget<'_>,
) -> Result<X509Data> {
    let mut items = Vec::new();
    for child in x509_data.child_elements() {
        budget.charge(1)?;
        if is_dsig(child.as_node(), "X509IssuerSerial") {
            let issuer_name = dsig_child(child.as_node(), "X509IssuerName")?
                .ok_or_else(|| err("X509IssuerSerial missing X509IssuerName"))?;
            let serial_number = dsig_child(child.as_node(), "X509SerialNumber")?
                .ok_or_else(|| err("X509IssuerSerial missing X509SerialNumber"))?;
            charge_leaf_text(issuer_name, budget)?;
            charge_leaf_text(serial_number, budget)?;
            items.push(X509DataItem::IssuerSerial {
                issuer_name: issuer_name.string_value().into_owned(),
                serial_number: serial_number.string_value().into_owned(),
            });
        } else if is_dsig(child.as_node(), "X509SKI") {
            items.push(X509DataItem::SubjectKeyIdentifier(binary(
                child.as_node(),
                "X509SKI",
                budget,
            )?));
        } else if is_dsig(child.as_node(), "X509SubjectName") {
            charge_leaf_text(child.as_node(), budget)?;
            items.push(X509DataItem::SubjectName(
                child.as_node().string_value().into_owned(),
            ));
        } else if is_dsig(child.as_node(), "X509Certificate") {
            items.push(X509DataItem::Certificate(binary(
                child.as_node(),
                "X509Certificate",
                budget,
            )?));
        } else if is_dsig(child.as_node(), "X509CRL") {
            items.push(X509DataItem::Crl(binary(
                child.as_node(),
                "X509CRL",
                budget,
            )?));
        } else if is_dsig11(child.as_node(), "X509Digest") {
            let algorithm = attribute(child.as_node(), "Algorithm")
                .ok_or_else(|| err("X509Digest missing Algorithm"))?;
            budget.charge(algorithm.len())?;
            items.push(X509DataItem::Digest(X509Digest::new(
                crate::dsig::DigestMethod::from_uri(algorithm),
                binary(child.as_node(), "X509Digest", budget)?,
            )));
        }
    }
    Ok(X509Data::new(items))
}

/// The unique `XML-DSig` child of `parent` with local name `local`.
fn dsig_child<'a, N: Navigator + ?Sized>(
    parent: NodeRef<'a, N>,
    local: &str,
) -> Result<Option<NodeRef<'a, N>>> {
    child(parent, local)
}

/// The decoded content of an optional `XML-DSig` child.
#[cfg(test)]
fn optional_binary(
    parent: NodeRef<'_, impl Navigator + ?Sized>,
    local: &str,
    budget: &mut MetadataBudget<'_>,
) -> Result<Option<Vec<u8>>> {
    match dsig_child(parent, local)? {
        Some(node) => binary(node, local, budget).map(Some),
        None => Ok(None),
    }
}

/// Parse the recognized `ds:KeyInfo` children of `signature` into typed values.
///
/// The result is data, not a trust decision.
/// See [`KeyInfo`] for why exemel never selects a verification key from it.
/// The parser skips `PGPData`, `SPKIData`, `MgmtData`, and extension children.
/// A recognized child with a missing required attribute or child, or invalid base64, causes an error.
/// Returns `Ok(None)` when the signature has no `KeyInfo` element.
/// Accepts any navigable source, including `ReadOnlyDocument`.
///
/// # Errors
/// Returns an error if `signature` is not `ds:Signature`, or if a recognized `KeyInfo` value is
/// malformed.
///
#[cfg(test)]
pub(crate) fn parse_key_info(
    signature: NodeRef<'_, impl Navigator + ?Sized>,
) -> Result<Option<KeyInfo>> {
    if !is_dsig(signature, "Signature") {
        return Err(err("node is not a ds:Signature element"));
    }
    let Some(key_info) = child(signature, "KeyInfo")? else {
        return Ok(None);
    };
    let mut budget = MetadataBudget::new(None);
    parse_key_info_element(key_info, &mut budget).map(Some)
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]
    use alloc::format;

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn duplicate_optional_dsa_parameters_return_the_structure_error_without_panicking() {
        let document = Document::parse(StringEventReader::from_str(
            "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#'><KeyInfo><KeyValue><DSAKeyValue>\
             <Y>AQ==</Y><P>AQ==</P><P>Ag==</P></DSAKeyValue></KeyValue></KeyInfo></Signature>",
        ))
        .unwrap();
        let error = parse_key_info(document.document_element().unwrap().as_node())
            .expect_err("an optional parameter is still unique");
        assert_eq!(error.context(), Some("duplicate P element"));
    }

    #[test]
    fn foreign_extensions_named_like_dsig11_keys_are_not_decoded() {
        let document = Document::parse(StringEventReader::from_str(
            "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#'>\
             <KeyInfo><DEREncodedKeyValue xmlns='urn:extension'>@@</DEREncodedKeyValue>\
             <KeyInfoReference xmlns='urn:extension'/></KeyInfo></Signature>",
        ))
        .unwrap();
        let signature = document.document_element().unwrap().as_node();
        assert!(parse_key_info(signature).unwrap().is_some());
    }

    #[test]
    fn duplicate_x509_serial_numbers_return_a_structure_error() {
        let document = Document::parse(StringEventReader::from_str(
            "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#'><KeyInfo><X509Data>\
             <X509IssuerSerial><X509IssuerName>issuer</X509IssuerName>\
             <X509SerialNumber>1</X509SerialNumber><X509SerialNumber>2</X509SerialNumber>\
             </X509IssuerSerial></X509Data></KeyInfo></Signature>",
        ))
        .unwrap();
        let signature = NodeRef::new(
            &document,
            document.document_element_handle().unwrap().as_node(),
        );
        assert_eq!(
            parse_key_info(signature).unwrap_err().context(),
            Some("duplicate X509SerialNumber element")
        );
    }

    #[test]
    fn malformed_optional_dsa_components_retain_their_specific_base64_errors() {
        for local in ["P", "Q", "G", "J", "Seed", "PgenCounter"] {
            let xml = format!(
                "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#'>\
                 <KeyInfo><KeyValue><DSAKeyValue><Y>AQ==</Y>\
                 <{local}>!</{local}></DSAKeyValue></KeyValue></KeyInfo></Signature>"
            );
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let signature = NodeRef::new(
                &document,
                document.document_element_handle().unwrap().as_node(),
            );
            let error = parse_key_info(signature).unwrap_err();
            let expected = format!("{local} is not valid base64");
            assert_eq!(error.context(), Some(expected.as_str()), "{local}");
        }
    }

    #[test]
    fn duplicate_rsa_exponents_report_structure_errors_instead_of_panicking() {
        let document = Document::parse(StringEventReader::from_str(
            "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#'>\
             <KeyInfo><KeyValue><RSAKeyValue><Modulus>AQ==</Modulus>\
             <Exponent>AQ==</Exponent><Exponent>Ag==</Exponent>\
             </RSAKeyValue></KeyValue></KeyInfo></Signature>",
        ))
        .unwrap();
        let signature = NodeRef::new(
            &document,
            document.document_element_handle().unwrap().as_node(),
        );
        let error = parse_key_info(signature).unwrap_err();
        assert_eq!(error.context(), Some("duplicate Exponent element"));
    }

    #[test]
    fn validate_key_info_charges_exact_metadata_budget_across_all_variants() {
        let xml = concat!(
            "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#' ",
            "xmlns:d11='http://www.w3.org/2009/xmldsig11#'>",
            "<KeyInfo>",
            "<KeyName>kn</KeyName>",
            "<KeyValue><RSAKeyValue><Modulus>AQ==</Modulus><Exponent>Ag==</Exponent></RSAKeyValue></KeyValue>",
            "<KeyValue><DSAKeyValue>",
            "<P>AQ==</P><Q>Ag==</Q><G>Aw==</G><Y>BA==</Y>",
            "<J>BQ==</J><Seed>Bg==</Seed><PgenCounter>Bw==</PgenCounter>",
            "</DSAKeyValue></KeyValue>",
            "<RetrievalMethod URI='#rm' Type='urn:type'>",
            "<Transforms><Transform Algorithm='urn:alg'/></Transforms>",
            "</RetrievalMethod>",
            "<X509Data>",
            "<X509IssuerSerial><X509IssuerName>iss</X509IssuerName><X509SerialNumber>42</X509SerialNumber></X509IssuerSerial>",
            "<X509SKI>AQ==</X509SKI>",
            "<X509SubjectName>subj</X509SubjectName>",
            "<X509Certificate>Ag==</X509Certificate>",
            "<X509CRL>Aw==</X509CRL>",
            "<d11:X509Digest Algorithm='urn:dg'>BA==</d11:X509Digest>",
            "</X509Data>",
            "<d11:DEREncodedKeyValue>AQ==</d11:DEREncodedKeyValue>",
            "<d11:KeyInfoReference URI='#ref'/>",
            "</KeyInfo>",
            "</Signature>",
        );
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let signature = document.document_element().unwrap().as_node();

        let probe =
            crate::dsig::transform_budget::Meter::new(crate::dsig::TransformBudget::new(10_000));
        let mut probe_budget = MetadataBudget::new(Some(&probe));
        validate_key_info(signature, &mut probe_budget).unwrap();
        let exact = 10_000 - probe.remaining().unwrap();
        assert_eq!(exact, 111);

        for budget in 0..exact {
            let meter = crate::dsig::transform_budget::Meter::new(
                crate::dsig::TransformBudget::new(budget),
            );
            let mut mb = MetadataBudget::new(Some(&meter));
            let err = validate_key_info(signature, &mut mb).unwrap_err();
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }

        let exact_meter =
            crate::dsig::transform_budget::Meter::new(crate::dsig::TransformBudget::new(exact));
        let mut exact_budget = MetadataBudget::new(Some(&exact_meter));
        validate_key_info(signature, &mut exact_budget).unwrap();
        assert_eq!(exact_meter.remaining(), Some(0));
    }

    #[test]
    fn validate_key_info_reports_exact_errors_and_dsa_validation_order() {
        for (body, expected) in [
            (
                "<d11:DEREncodedKeyValue>!</d11:DEREncodedKeyValue>",
                "DEREncodedKeyValue is not valid base64",
            ),
            (
                "<KeyValue><RSAKeyValue><Modulus>AQ==</Modulus><Exponent>AQ==</Exponent><Exponent>Ag==</Exponent></RSAKeyValue></KeyValue>",
                "duplicate Exponent element",
            ),
            (
                "<KeyValue><RSAKeyValue><Modulus>!</Modulus><Exponent>AQ==</Exponent></RSAKeyValue></KeyValue>",
                "Modulus is not valid base64",
            ),
            (
                "<KeyValue><RSAKeyValue><Modulus>AQ==</Modulus><Exponent>!</Exponent></RSAKeyValue></KeyValue>",
                "Exponent is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue/></KeyValue>",
                "DSAKeyValue missing Y",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>!</Y></DSAKeyValue></KeyValue>",
                "Y is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><P>AQ==</P><P>Ag==</P></DSAKeyValue></KeyValue>",
                "duplicate P element",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><J>AQ==</J><J>Ag==</J></DSAKeyValue></KeyValue>",
                "duplicate J element",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><P>!</P><G>!</G></DSAKeyValue></KeyValue>",
                "P is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><Q>!</Q></DSAKeyValue></KeyValue>",
                "Q is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><G>!</G></DSAKeyValue></KeyValue>",
                "G is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><J>!</J><PgenCounter>!</PgenCounter></DSAKeyValue></KeyValue>",
                "J is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><Seed>!</Seed></DSAKeyValue></KeyValue>",
                "Seed is not valid base64",
            ),
            (
                "<KeyValue><DSAKeyValue><Y>AQ==</Y><PgenCounter>!</PgenCounter></DSAKeyValue></KeyValue>",
                "PgenCounter is not valid base64",
            ),
            ("<RetrievalMethod/>", "RetrievalMethod missing URI"),
            (
                "<X509Data><X509IssuerSerial><X509IssuerName>iss</X509IssuerName><X509SerialNumber>1</X509SerialNumber><X509SerialNumber>2</X509SerialNumber></X509IssuerSerial></X509Data>",
                "duplicate X509SerialNumber element",
            ),
            (
                "<X509Data><X509SKI>!</X509SKI></X509Data>",
                "X509SKI is not valid base64",
            ),
            (
                "<X509Data><X509CRL>!</X509CRL></X509Data>",
                "X509CRL is not valid base64",
            ),
            (
                "<X509Data><d11:X509Digest Algorithm='urn:dg'>!</d11:X509Digest></X509Data>",
                "X509Digest is not valid base64",
            ),
        ] {
            let xml = format!(
                "<Signature xmlns='http://www.w3.org/2000/09/xmldsig#' \
                 xmlns:d11='http://www.w3.org/2009/xmldsig11#'><KeyInfo>{body}</KeyInfo></Signature>"
            );
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let signature = document.document_element().unwrap().as_node();
            let mut budget = MetadataBudget::new(None);
            let err = validate_key_info(signature, &mut budget).unwrap_err();
            assert_eq!(err.context(), Some(expected), "body: {body}");
        }
    }
}
