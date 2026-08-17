use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::fmt::Write as _;

pub(crate) fn fixture(
    rows: usize,
    digest_algorithm: &str,
    signature_algorithm: &str,
    hash: impl Fn(&[u8]) -> Vec<u8>,
) -> (String, String, String) {
    const DS: &str = "http://www.w3.org/2000/09/xmldsig#";
    const EXCLUSIVE: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
    const SAML: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
    const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
    let mut payload = String::new();
    payload.push_str("<saml:AttributeStatement><saml:Attribute Name=\"roles\"><saml:AttributeValue><m:Group><m:Container><m:Section>");
    for row in 0..rows {
        write!(payload, "<m:Value xsi:type=\"keep:string\">{row}</m:Value>").unwrap();
    }
    payload.push_str("</m:Section></m:Container></m:Group></saml:AttributeValue></saml:Attribute></saml:AttributeStatement>");
    let reference = format!(
        "<saml:Assertion xmlns:keep=\"urn:kept\" xmlns:m=\"urn:metadata\" xmlns:saml=\"{SAML}\" xmlns:xsi=\"{XSI}\" m:version=\"1\">{payload}</saml:Assertion>"
    );
    let digest = STANDARD.encode(hash(reference.as_bytes()));
    let info = format!(
        "<ds:SignedInfo xmlns:ds=\"{DS}\"><ds:CanonicalizationMethod Algorithm=\"{EXCLUSIVE}\"></ds:CanonicalizationMethod><ds:SignatureMethod Algorithm=\"{signature_algorithm}\"></ds:SignatureMethod><ds:Reference URI=\"\"><ds:Transforms><ds:Transform Algorithm=\"{DS}enveloped-signature\"></ds:Transform><ds:Transform Algorithm=\"{EXCLUSIVE}\"><ec:InclusiveNamespaces xmlns:ec=\"{EXCLUSIVE}\" PrefixList=\"keep xsi\"></ec:InclusiveNamespaces></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm=\"{digest_algorithm}\"></ds:DigestMethod><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
    );
    let signature = STANDARD.encode(hash(info.as_bytes()));
    let xml = format!(
        "<saml:Assertion xmlns:ds=\"{DS}\" xmlns:saml=\"{SAML}\" xmlns:xsi=\"{XSI}\" xmlns:keep=\"urn:kept\" xmlns:m=\"urn:metadata\" m:version=\"1\">{payload}<ds:Signature>{info}<ds:SignatureValue>{signature}</ds:SignatureValue></ds:Signature></saml:Assertion>"
    );
    (xml, reference, info)
}
