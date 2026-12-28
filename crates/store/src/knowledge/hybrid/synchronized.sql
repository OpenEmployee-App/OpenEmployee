SELECT v.citation_id FROM knowledge_object_rights g
    JOIN readable_passages p ON p.principal_id=g.principal_id AND p.object_id=g.object_id
        AND p.revision=g.revision AND p.collection_id=$2
    JOIN {} v ON v.citation_id=p.citation_id
    WHERE g.principal_id=$1 AND g.expires_at>statement_timestamp()
    ORDER BY (v.embedding <=> (SELECT $3::text::vector)) + 0, v.citation_id LIMIT 50
